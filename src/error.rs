//! Application errors with stable categories, formatting, and exit codes.

use std::fmt;

use crate::exit;

/// Stable error categories used in user-facing messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    Argument,
    Config,
    Runtime,
    Interrupted,
}

impl ErrorCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Argument => "argument",
            Self::Config => "config",
            Self::Runtime => "runtime",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            Self::Argument | Self::Runtime => exit::RUNTIME_ERROR,
            Self::Config => exit::CONFIG_ERROR,
            Self::Interrupted => exit::INTERRUPTED,
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An error that can be printed as `picro: <category>: <message>`.
///
/// Unsupported-feature errors are deliberately printed as
/// `picro: <flag> is not supported in this build`, matching the CLI spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppError {
    category: ErrorCategory,
    message: String,
    bare: bool,
}

impl AppError {
    pub fn new(category: ErrorCategory, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
            bare: false,
        }
    }

    pub fn argument(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Argument, message)
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Config, message)
    }

    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Runtime, message)
    }

    pub fn interrupted(message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Interrupted, message)
    }

    pub fn unsupported(feature: impl Into<String>) -> Self {
        Self {
            category: ErrorCategory::Argument,
            message: format!("{} is not supported in this build", feature.into()),
            bare: true,
        }
    }

    /// An argument error whose message is fixed by the spec and therefore
    /// printed as `picro: <message>` without the category prefix.
    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            category: ErrorCategory::Argument,
            message: message.into(),
            bare: true,
        }
    }

    pub fn category(&self) -> ErrorCategory {
        self.category
    }

    pub fn exit_code(&self) -> i32 {
        self.category.exit_code()
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.bare {
            write!(f, "picro: {}", self.message)
        } else {
            write!(f, "picro: {}: {}", self.category, self.message)
        }
    }
}

impl std::error::Error for AppError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_categorized_errors() {
        let err = AppError::argument("--provider requires --model");
        assert_eq!(
            err.to_string(),
            "picro: argument: --provider requires --model"
        );
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn formats_unsupported_features_without_a_category() {
        let err = AppError::unsupported("--mode rpc");
        assert_eq!(
            err.to_string(),
            "picro: --mode rpc is not supported in this build"
        );
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn plain_errors_keep_the_spec_message() {
        let err = AppError::plain("image input is not supported");
        assert_eq!(err.to_string(), "picro: image input is not supported");
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn config_errors_exit_with_two() {
        assert_eq!(AppError::config("missing models.json").exit_code(), 2);
    }

    #[test]
    fn interrupted_errors_exit_with_130() {
        assert_eq!(AppError::interrupted("SIGINT").exit_code(), 130);
    }
}
