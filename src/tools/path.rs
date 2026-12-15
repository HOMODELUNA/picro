//! Path resolution shared by the file tools (spec sections 8.2–8.5, 8.7).
//!
//! Relative paths resolve against the session working directory and a leading
//! `~` expands to the home directory. Absolute paths stay absolute: v1 has no
//! sandbox, only a resolution rule (spec section 8.7).

use std::path::{Path, PathBuf};

/// Resolve a tool path against the session cwd, expanding a leading `~`.
pub(crate) fn resolve_path(cwd: &Path, path: &str) -> PathBuf {
    let expanded = expand_tilde(path);
    if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    }
}

/// Expand `~` and `~/...` to the user's home directory.
pub(crate) fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(path));
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_resolve_against_the_cwd() {
        assert_eq!(
            resolve_path(Path::new("/work"), "notes.txt"),
            PathBuf::from("/work/notes.txt")
        );
    }

    #[test]
    fn absolute_paths_stay_absolute() {
        assert_eq!(
            resolve_path(Path::new("/work"), "/etc/hosts"),
            PathBuf::from("/etc/hosts")
        );
    }

    #[test]
    fn tilde_expands_to_the_home_directory() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/notes.txt"), home.join("notes.txt"));
        assert_eq!(expand_tilde("~notes"), PathBuf::from("~notes"));
    }
}
