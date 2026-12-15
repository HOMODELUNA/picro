//! HTTP transport for OpenAI-compatible endpoints.
//!
//! [`HttpProvider::stream`] sends one `/chat/completions` request and returns a
//! normalized event stream. Transport and HTTP failures become
//! [`StreamEvent::Error`], with the response body truncated to 4 KiB and every
//! credential scrubbed, so callers never have to inspect wire errors
//! themselves.

use std::collections::VecDeque;
use std::pin::Pin;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::{self, Stream};
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};

use crate::error::AppError;
use crate::provider::openai::{self, StreamMapper};
use crate::provider::retry::{is_retryable_status, parse_retry_after};
use crate::provider::sse::SseDecoder;
use crate::provider::{ChatRequest, EventStream, Provider, StreamEvent};

/// Provider error bodies are truncated to this many bytes.
pub const MAX_ERROR_BODY: usize = 4 * 1024;

/// Placeholder substituted for credentials in error text.
const REDACTED: &str = "[redacted]";

type ByteStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send + 'static>>;

/// OpenAI-compatible provider backed by `reqwest`.
#[derive(Debug, Clone)]
pub struct HttpProvider {
    client: reqwest::Client,
}

impl Provider for HttpProvider {
    fn stream<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<EventStream, AppError>> + Send + 'a>,
    > {
        Box::pin(HttpProvider::stream(self, request))
    }
}

impl Default for HttpProvider {
    fn default() -> Self {
        Self::new().expect("the default HTTP client always builds")
    }
}

impl HttpProvider {
    pub fn new() -> Result<Self, AppError> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|err| AppError::runtime(format!("cannot create the HTTP client: {err}")))?;
        Ok(Self { client })
    }

    /// Use a caller-provided client (for timeouts or tests).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Send the request and normalize the response.
    ///
    /// Configuration problems (invalid `baseUrl`, invalid header names) are
    /// [`AppError`]s raised before any I/O. Everything after the request is
    /// sent is reported through the returned stream.
    pub async fn stream(&self, request: &ChatRequest) -> Result<EventStream, AppError> {
        let url = chat_completions_url(&request.model.base_url, &request.model.provider)?;
        let body = openai::request_body(request);
        let secrets = secrets(request);
        let headers = request_headers(request)?;

        let request_builder = self.client.post(url).headers(headers).json(&body);

        let response = match request_builder.send().await {
            Ok(response) => response,
            Err(err) => {
                let message = sanitize(
                    &format!("cannot reach provider '{}': {err}", request.model.provider),
                    &secrets,
                );
                return Ok(error_stream(message, true, None));
            }
        };

        let status = response.status();
        if !status.is_success() {
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_retry_after);
            let body = match response.text().await {
                Ok(body) => body,
                Err(err) => format!("<cannot read the error body: {err}>"),
            };
            let message = sanitize(&format!("HTTP {status}: {}", body.trim()), &secrets);
            return Ok(error_stream(message, retryable_status(status), retry_after));
        }

        let source = response.bytes_stream().map(|chunk| {
            chunk
                .map(|bytes| bytes.to_vec())
                .map_err(|err| err.to_string())
        });
        Ok(event_stream(Box::pin(source), secrets))
    }
}

/// Build the request headers: resolved `models.json` headers first, then the
/// credential header, so the API key always wins.
fn request_headers(request: &ChatRequest) -> Result<HeaderMap, AppError> {
    let mut headers = HeaderMap::new();
    for (name, value) in &request.credentials.headers {
        let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            AppError::config(format!("invalid header name '{name}' in models.json"))
        })?;
        let header_value = HeaderValue::from_str(value).map_err(|_| {
            AppError::config(format!("invalid value for header '{name}' in models.json"))
        })?;
        headers.insert(header_name, header_value);
    }

    if let Some(key) = request.credentials.api_key.as_deref() {
        if request.model.auth_header != Some(false) {
            let value = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| {
                AppError::config(format!(
                    "invalid API key for provider '{}'",
                    request.model.provider
                ))
            })?;
            headers.insert(AUTHORIZATION, value);
        }
    }

    Ok(headers)
}

/// `{baseUrl}/chat/completions`, rejecting base URLs that are not URLs.
pub fn chat_completions_url(base_url: &str, provider: &str) -> Result<reqwest::Url, AppError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let url = format!("{trimmed}/chat/completions");
    reqwest::Url::parse(&url).map_err(|err| {
        AppError::config(format!(
            "invalid baseUrl '{base_url}' for provider '{provider}': {err}"
        ))
    })
}

fn secrets(request: &ChatRequest) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Some(key) = request.credentials.api_key.as_deref() {
        if !key.is_empty() {
            secrets.push(key.to_string());
        }
    }
    for value in request.credentials.headers.values() {
        if !value.is_empty() {
            secrets.push(value.clone());
        }
    }
    secrets
}

/// Whether an HTTP status is worth retrying (spec section 6.7).
pub fn retryable_status(status: StatusCode) -> bool {
    is_retryable_status(status.as_u16())
}

fn error_stream(message: String, retryable: bool, retry_after: Option<Duration>) -> EventStream {
    Box::pin(stream::once(async move {
        StreamEvent::Error {
            message,
            retryable,
            retry_after,
        }
    }))
}

/// Replace every credential in `text` and truncate it to
/// [`MAX_ERROR_BODY`].
pub fn sanitize(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret, REDACTED);
        }
    }
    truncate(&text, MAX_ERROR_BODY)
}

fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

struct StreamState {
    source: ByteStream,
    decoder: SseDecoder,
    mapper: StreamMapper,
    pending: VecDeque<StreamEvent>,
    finished: bool,
    secrets: Vec<String>,
}

fn event_stream(source: ByteStream, secrets: Vec<String>) -> EventStream {
    let state = StreamState {
        source,
        decoder: SseDecoder::new(),
        mapper: StreamMapper::new(),
        pending: VecDeque::new(),
        finished: false,
        secrets,
    };

    Box::pin(stream::unfold(state, |mut state| async move {
        loop {
            if let Some(event) = state.pending.pop_front() {
                return Some((event, state));
            }
            if state.finished {
                return None;
            }

            match state.source.next().await {
                Some(Ok(chunk)) => {
                    for payload in state.decoder.push(&chunk) {
                        for event in state.mapper.process(&payload) {
                            state.pending.push_back(redact(event, &state.secrets));
                        }
                        if state.mapper.is_finished() {
                            state.finished = true;
                            break;
                        }
                    }
                }
                Some(Err(message)) => {
                    state.finished = true;
                    state.pending.push_back(StreamEvent::Error {
                        message: sanitize(&format!("stream error: {message}"), &state.secrets),
                        retryable: true,
                        retry_after: None,
                    });
                }
                None => {
                    state.finished = true;
                    for event in state.mapper.eof() {
                        state.pending.push_back(redact(event, &state.secrets));
                    }
                }
            }
        }
    }))
}

fn redact(event: StreamEvent, secrets: &[String]) -> StreamEvent {
    match event {
        StreamEvent::Error {
            message,
            retryable,
            retry_after,
        } => StreamEvent::Error {
            message: sanitize(&message, secrets),
            retryable,
            retry_after,
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_base_urls() {
        let err = chat_completions_url("not a url", "local").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("invalid baseUrl"));
    }

    #[test]
    fn builds_the_chat_completions_url() {
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1", "openai")
                .unwrap()
                .as_str(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("http://localhost:11434/v1/", "local")
                .unwrap()
                .as_str(),
            "http://localhost:11434/v1/chat/completions"
        );
    }

    #[test]
    fn classifies_retryable_statuses() {
        for status in [408, 409, 429, 500, 502, 503, 504] {
            assert!(retryable_status(StatusCode::from_u16(status).unwrap()));
        }
        for status in [400, 401, 403, 404, 422] {
            assert!(!retryable_status(StatusCode::from_u16(status).unwrap()));
        }
    }

    #[test]
    fn sanitize_removes_credentials_and_truncates() {
        let secrets = vec!["sk-secret".to_string(), "header-token".to_string()];
        let text = "failed for sk-secret and header-token".to_string();
        assert_eq!(
            sanitize(&text, &secrets),
            "failed for [redacted] and [redacted]"
        );

        let long = "é".repeat(MAX_ERROR_BODY);
        let truncated = sanitize(&long, &[]);
        assert!(truncated.len() <= MAX_ERROR_BODY + '…'.len_utf8());
        assert!(truncated.ends_with('…'));
        assert!(truncated.is_char_boundary(truncated.len() - '…'.len_utf8()));
    }
}
