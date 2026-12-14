//! Resolution and rendering of the `<docs>` section (spec section 9.5).
//!
//! The docs directory is resolved as `PICRO_DOCS_DIR` > `<exe dir>/docs/` >
//! the compile-time default. `README.md` always sits next to the docs
//! directory, in its parent.

use std::path::{Path, PathBuf};

/// Environment variable that overrides the docs directory.
pub const DOCS_DIR_ENV: &str = "PICRO_DOCS_DIR";

/// Resolved documentation locations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsPaths {
    /// The `docs/` directory.
    pub dir: PathBuf,
    /// The `README.md` next to it.
    pub readme: PathBuf,
}

impl DocsPaths {
    /// Build the pair from a docs directory; the README is its sibling.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let readme = dir
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join("README.md");
        Self { dir, readme }
    }
}

/// Resolve the docs directory from the process environment and executable.
pub fn resolve() -> DocsPaths {
    let env = std::env::var_os(DOCS_DIR_ENV)
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty());
    resolve_with(env.as_deref(), std::env::current_exe().ok().as_deref())
}

/// Testable form of [`resolve`].
pub fn resolve_with(env: Option<&Path>, exe: Option<&Path>) -> DocsPaths {
    if let Some(dir) = env {
        return DocsPaths::new(dir);
    }

    if let Some(dir) = exe.and_then(|exe| exe.parent()).map(|dir| dir.join("docs")) {
        if dir.is_dir() {
            return DocsPaths::new(dir);
        }
    }

    DocsPaths::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs"))
}

/// Render the `<docs>` section body.
pub fn render(paths: &DocsPaths) -> String {
    format!(
        "picro documentation:\n\
         - README: {readme}\n\
         - Additional docs: {docs}\n\
         - When reading picro docs, resolve docs/... under Additional docs, not the current working directory\n\
         - picro v1 does not support pi TypeScript extensions, packages, themes, MCP, or RPC",
        readme = paths.readme.display(),
        docs = paths.dir.display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_sits_next_to_the_docs_directory() {
        let paths = DocsPaths::new("/opt/picro/docs");
        assert_eq!(paths.dir, PathBuf::from("/opt/picro/docs"));
        assert_eq!(paths.readme, PathBuf::from("/opt/picro/README.md"));
    }

    #[test]
    fn the_environment_variable_wins() {
        let paths = resolve_with(Some(Path::new("/env/docs")), Some(Path::new("/exe/picro")));
        assert_eq!(paths.dir, PathBuf::from("/env/docs"));
        assert_eq!(paths.readme, PathBuf::from("/env/README.md"));
    }

    #[test]
    fn an_existing_sibling_docs_directory_wins_over_the_compile_time_path() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("bin/picro");
        let docs = temp.path().join("bin/docs");
        std::fs::create_dir_all(&docs).unwrap();

        let paths = resolve_with(None, Some(&exe));
        assert_eq!(paths.dir, docs);
        assert_eq!(paths.readme, temp.path().join("bin/README.md"));
    }

    #[test]
    fn falls_back_to_the_compile_time_default() {
        let paths = resolve_with(None, Some(Path::new("/missing/picro")));
        assert_eq!(
            paths.dir,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs")
        );
    }

    #[test]
    fn render_lists_the_four_fixed_lines() {
        let text = render(&DocsPaths::new("/opt/picro/docs"));
        assert_eq!(
            text,
            "picro documentation:\n\
             - README: /opt/picro/README.md\n\
             - Additional docs: /opt/picro/docs\n\
             - When reading picro docs, resolve docs/... under Additional docs, not the current working directory\n\
             - picro v1 does not support pi TypeScript extensions, packages, themes, MCP, or RPC"
        );
    }
}
