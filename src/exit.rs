//! Process exit codes shared by the CLI and error types.

/// Successful completion.
pub const OK: i32 = 0;

/// Runtime or argument error.
pub const RUNTIME_ERROR: i32 = 1;

/// Configuration error.
pub const CONFIG_ERROR: i32 = 2;

/// Process interrupted by SIGINT.
pub const INTERRUPTED: i32 = 130;

/// Process terminated by SIGTERM.
pub const TERMINATED: i32 = 143;

/// Process terminated by SIGHUP.
pub const HANGUP: i32 = 129;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_match_the_spec() {
        assert_eq!(OK, 0);
        assert_eq!(RUNTIME_ERROR, 1);
        assert_eq!(CONFIG_ERROR, 2);
        assert_eq!(INTERRUPTED, 130);
        assert_eq!(TERMINATED, 143);
        assert_eq!(HANGUP, 129);
    }
}
