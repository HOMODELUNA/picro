//! Host header validation for the loopback-only default.
//!
//! When picro listens on a loopback address it only accepts loopback `Host`
//! values, which blocks DNS-rebinding attacks. A non-loopback bind is explicit
//! operator intent, so host validation is left to the reverse proxy until a
//! dedicated allow-list is introduced.

use std::net::IpAddr;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

use super::AppState;
use super::assets::plain_error;

pub async fn validate_host(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if !is_loopback_bind(&state.bind_host) {
        return next.run(request).await;
    }

    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());

    match host {
        Some(host) if is_loopback_host(host) => next.run(request).await,
        _ => plain_error(StatusCode::BAD_REQUEST, "invalid Host header"),
    }
}

fn is_loopback_bind(host: &str) -> bool {
    let host = host.trim();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    parse_ip(host).is_some_and(|ip| ip.is_loopback())
}

fn is_loopback_host(host: &str) -> bool {
    let host = host_name(host.trim());
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    parse_ip(host).is_some_and(|ip| ip.is_loopback())
}

/// Strip an optional port from a Host header value.
fn host_name(host: &str) -> &str {
    if host.starts_with('[') {
        return match host.find(']') {
            Some(end) => &host[..=end],
            None => host,
        };
    }

    // A bare IPv6 address has no unambiguous port suffix.
    if host.parse::<IpAddr>().is_ok() {
        return host;
    }

    match host.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => {
            name
        }
        _ => host,
    }
}

fn parse_ip(host: &str) -> Option<IpAddr> {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}
