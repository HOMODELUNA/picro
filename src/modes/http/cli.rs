//! HTTP mode settings: bind address and Web UI assets directory.

use std::path::PathBuf;

use crate::cli::Cli;
use crate::error::AppError;

/// Environment variable that overrides the HTTP bind host.
pub const HOST_ENV: &str = "PICRO_WEB_HOST";
/// Environment variable that overrides the HTTP bind port.
pub const PORT_ENV: &str = "PICRO_WEB_PORT";
/// Environment variable that points at a built Web UI directory.
pub const WEBUI_ASSETS_ENV: &str = "PICRO_WEBUI_ASSETS";

/// Default bind host: loopback only.
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// Default HTTP port.
pub const DEFAULT_PORT: u16 = 30141;

/// Resolved settings for an HTTP run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSettings {
    pub host: String,
    pub port: u16,
    /// Explicit assets directory, if any. Relative paths stay relative here and
    /// are made absolute when the directory is opened.
    pub assets: Option<PathBuf>,
}

/// Environment values used by [`resolve_with`].
#[derive(Debug, Clone, Default)]
pub struct HttpEnv {
    pub host: Option<String>,
    pub port: Option<String>,
    pub webui_assets: Option<PathBuf>,
}

impl HttpEnv {
    /// Read the process environment.
    pub fn from_process() -> Self {
        Self {
            host: std::env::var(HOST_ENV).ok(),
            port: std::env::var(PORT_ENV).ok(),
            webui_assets: std::env::var_os(WEBUI_ASSETS_ENV).map(PathBuf::from),
        }
    }
}

/// Resolve HTTP settings from CLI flags and the process environment.
pub fn resolve(cli: &Cli) -> Result<HttpSettings, AppError> {
    resolve_with(cli, &HttpEnv::from_process())
}

/// Testable form of [`resolve`]. CLI values win over environment values.
pub fn resolve_with(cli: &Cli, env: &HttpEnv) -> Result<HttpSettings, AppError> {
    let host = match cli.host.clone().or_else(|| non_empty(env.host.as_deref())) {
        Some(host) => host,
        None => DEFAULT_HOST.to_string(),
    };

    if host.trim().is_empty() {
        return Err(AppError::argument("--host cannot be empty"));
    }

    let port = match cli.port {
        Some(port) => port,
        None => match non_empty(env.port.as_deref()) {
            Some(value) => value.parse::<u16>().map_err(|_| {
                AppError::config(format!(
                    "invalid value '{value}' for {PORT_ENV}: expected a port number between 0 and 65535"
                ))
            })?,
            None => DEFAULT_PORT,
        },
    };

    let assets = cli
        .webui_assets
        .clone()
        .or_else(|| env.webui_assets.clone())
        .filter(|path| !path.as_os_str().is_empty());

    Ok(HttpSettings { host, port, assets })
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        let mut values = vec!["picro"];
        values.extend_from_slice(args);
        Cli::try_parse_normalized_from(values).expect("arguments should parse")
    }

    #[test]
    fn defaults_to_loopback_and_the_default_port() {
        let settings = resolve_with(&cli(&["--mode", "http"]), &HttpEnv::default()).unwrap();
        assert_eq!(settings.host, DEFAULT_HOST);
        assert_eq!(settings.port, DEFAULT_PORT);
        assert_eq!(settings.assets, None);
    }

    #[test]
    fn cli_values_win_over_environment_values() {
        let cli = cli(&[
            "--mode",
            "http",
            "--host",
            "0.0.0.0",
            "--port",
            "8080",
            "--webui-assets",
            "/cli/dist",
        ]);
        let env = HttpEnv {
            host: Some("192.0.2.1".to_string()),
            port: Some("9090".to_string()),
            webui_assets: Some(PathBuf::from("/env/dist")),
        };
        let settings = resolve_with(&cli, &env).unwrap();
        assert_eq!(settings.host, "0.0.0.0");
        assert_eq!(settings.port, 8080);
        assert_eq!(settings.assets, Some(PathBuf::from("/cli/dist")));
    }

    #[test]
    fn environment_values_are_used_when_flags_are_absent() {
        let env = HttpEnv {
            host: Some("127.0.0.2".to_string()),
            port: Some("9090".to_string()),
            webui_assets: Some(PathBuf::from("/env/dist")),
        };
        let settings = resolve_with(&cli(&["--mode", "http"]), &env).unwrap();
        assert_eq!(settings.host, "127.0.0.2");
        assert_eq!(settings.port, 9090);
        assert_eq!(settings.assets, Some(PathBuf::from("/env/dist")));
    }

    #[test]
    fn blank_environment_values_fall_back_to_defaults() {
        let env = HttpEnv {
            host: Some("  ".to_string()),
            port: Some(String::new()),
            webui_assets: Some(PathBuf::new()),
        };
        let settings = resolve_with(&cli(&["--mode", "http"]), &env).unwrap();
        assert_eq!(settings.host, DEFAULT_HOST);
        assert_eq!(settings.port, DEFAULT_PORT);
        assert_eq!(settings.assets, None);
    }

    #[test]
    fn invalid_environment_port_is_a_config_error_with_the_variable_name() {
        let env = HttpEnv {
            port: Some("not-a-port".to_string()),
            ..HttpEnv::default()
        };
        let err = resolve_with(&cli(&["--mode", "http"]), &env).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains(PORT_ENV));
        assert!(err.to_string().contains("not-a-port"));
    }
}
