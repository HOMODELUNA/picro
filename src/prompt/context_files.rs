//! Discovery and rendering of the `<project_context>` section
//! (spec section 9.6).
//!
//! The agent directory is searched first, then every directory from the
//! filesystem root down to the working directory. In each directory the first
//! existing name from [`FILE_CANDIDATES`] wins. A file reached twice through
//! different paths (for example through a symlink) is injected only once, where
//! identity is the canonical path.
//!
//! A file that cannot be read is reported through [`Diagnostics`] and skipped,
//! so a broken context file never blocks startup. An unusable agent directory
//! is a configuration error, matching the rest of the configuration loader.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::config::Diagnostics;
use crate::error::AppError;

/// Context file names, in priority order within one directory.
pub const FILE_CANDIDATES: [&str; 5] = [
    "AGENTS.override.md",
    "AGENTS.md",
    "AGENTS.MD",
    "CLAUDE.md",
    "CLAUDE.MD",
];

/// First line of the `<project_context>` section body.
pub const HEADER: &str = "Project-specific instructions and guidelines:";

/// One loaded project context file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
    /// Canonical, absolute path shown in the `path` attribute.
    pub path: PathBuf,
    /// File contents as read from disk.
    pub content: String,
}

impl ContextFile {
    /// Render this file as one `<project_instructions>` block.
    pub fn render(&self) -> String {
        format!(
            "<project_instructions path=\"{}\">\n{}\n</project_instructions>",
            self.path.display(),
            self.content.trim_end()
        )
    }
}

/// Discover project context files: agent directory first, then root → cwd.
pub fn discover(
    agent_dir: &Path,
    cwd: &Path,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<ContextFile>, AppError> {
    check_agent_dir(agent_dir)?;

    let mut files = Vec::new();
    let mut seen = HashSet::new();

    load_first_match(agent_dir, diagnostics, &mut files, &mut seen);

    let mut chain: Vec<&Path> = cwd.ancestors().collect();
    chain.reverse();
    for dir in chain {
        load_first_match(dir, diagnostics, &mut files, &mut seen);
    }

    Ok(files)
}

/// Render the `<project_context>` section body.
pub fn render(files: &[ContextFile]) -> String {
    let mut body = String::from(HEADER);
    if files.is_empty() {
        return body;
    }

    body.push_str("\n\n");
    body.push_str(
        &files
            .iter()
            .map(ContextFile::render)
            .collect::<Vec<_>>()
            .join("\n\n"),
    );
    body
}

/// Reject an agent directory that exists but cannot be used as a directory.
fn check_agent_dir(agent_dir: &Path) -> Result<(), AppError> {
    match fs::metadata(agent_dir) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(AppError::config(format!(
            "agent directory {} is not a directory",
            agent_dir.display()
        ))),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::config(format!(
            "cannot read agent directory {}: {err}",
            agent_dir.display()
        ))),
    }
}

/// Load the highest-priority context file in `dir`, once per canonical path.
fn load_first_match(
    dir: &Path,
    diagnostics: &mut Diagnostics,
    files: &mut Vec<ContextFile>,
    seen: &mut HashSet<PathBuf>,
) {
    let Some(path) = FILE_CANDIDATES
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
    else {
        return;
    };

    let path = fs::canonicalize(&path).unwrap_or(path);
    if !seen.insert(path.clone()) {
        return;
    }

    match fs::read_to_string(&path) {
        Ok(content) => files.push(ContextFile { path, content }),
        Err(err) => diagnostics.warn_once(format!(
            "cannot read context file {}: {err}; skipping",
            path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn canonical(path: &Path) -> PathBuf {
        fs::canonicalize(path).unwrap()
    }

    /// Contents of the discovered files that live under `root`, in order.
    fn contents_under(files: &[ContextFile], root: &Path) -> Vec<String> {
        let root = canonical(root);
        files
            .iter()
            .filter(|file| file.path.starts_with(&root))
            .map(|file| file.content.clone())
            .collect()
    }

    fn paths_under(files: &[ContextFile], root: &Path) -> Vec<PathBuf> {
        let root = canonical(root);
        files
            .iter()
            .filter(|file| file.path.starts_with(&root))
            .map(|file| file.path.clone())
            .collect()
    }

    #[test]
    fn the_agent_directory_is_searched_before_the_working_directory() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&agent).unwrap();
        write(&agent.join("AGENTS.md"), "agent rules");
        write(&cwd.join("AGENTS.md"), "project rules");

        let mut diagnostics = Diagnostics::new();
        let files = discover(&agent, &cwd, &mut diagnostics).unwrap();

        assert_eq!(
            contents_under(&files, temp.path()),
            ["agent rules", "project rules"]
        );
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn every_directory_from_root_to_cwd_is_searched_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        fs::create_dir_all(&agent).unwrap();
        write(&project.join("AGENTS.md"), "root");
        write(&project.join("nested/AGENTS.md"), "middle");
        write(&project.join("nested/deeper/AGENTS.md"), "leaf");

        let cwd = project.join("nested/deeper");
        let mut diagnostics = Diagnostics::new();
        let files = discover(&agent, &cwd, &mut diagnostics).unwrap();

        assert_eq!(
            paths_under(&files, &project),
            [
                canonical(&project.join("AGENTS.md")),
                canonical(&project.join("nested/AGENTS.md")),
                canonical(&project.join("nested/deeper/AGENTS.md")),
            ]
        );
    }

    #[test]
    fn override_wins_over_every_other_candidate_in_a_directory() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&agent).unwrap();
        write(&cwd.join("AGENTS.override.md"), "override");
        write(&cwd.join("AGENTS.md"), "agents");
        write(&cwd.join("CLAUDE.md"), "claude");

        let mut diagnostics = Diagnostics::new();
        let files = discover(&agent, &cwd, &mut diagnostics).unwrap();

        assert_eq!(contents_under(&files, temp.path()), ["override"]);
    }

    #[test]
    fn agents_md_wins_over_agents_md_uppercase() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&agent).unwrap();
        write(&cwd.join("AGENTS.md"), "lower");
        write(&cwd.join("AGENTS.MD"), "upper");

        let mut diagnostics = Diagnostics::new();
        let files = discover(&agent, &cwd, &mut diagnostics).unwrap();

        assert_eq!(contents_under(&files, temp.path()), ["lower"]);
    }

    #[test]
    fn uppercase_agents_and_claude_names_are_fallbacks() {
        for name in ["AGENTS.MD", "CLAUDE.md", "CLAUDE.MD"] {
            let temp = tempfile::tempdir().unwrap();
            let agent = temp.path().join("agent");
            let cwd = temp.path().join("project");
            fs::create_dir_all(&agent).unwrap();
            write(&cwd.join(name), "from the fallback");

            let mut diagnostics = Diagnostics::new();
            let files = discover(&agent, &cwd, &mut diagnostics).unwrap();

            assert_eq!(
                contents_under(&files, temp.path()),
                ["from the fallback"],
                "{name} should be discovered"
            );
        }
    }

    #[test]
    fn an_agent_directory_equal_to_cwd_injects_the_file_once() {
        let temp = tempfile::tempdir().unwrap();
        let shared = temp.path().join("shared");
        write(&shared.join("AGENTS.md"), "shared rules");

        let mut diagnostics = Diagnostics::new();
        let files = discover(&shared, &shared, &mut diagnostics).unwrap();

        assert_eq!(contents_under(&files, temp.path()), ["shared rules"]);
        assert_eq!(paths_under(&files, temp.path()).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_duplicate_is_injected_once() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        write(&real.join("AGENTS.md"), "shared rules");
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let mut diagnostics = Diagnostics::new();
        let files = discover(&link, &real, &mut diagnostics).unwrap();

        assert_eq!(paths_under(&files, temp.path()).len(), 1);
        assert_eq!(contents_under(&files, temp.path()), ["shared rules"]);
    }

    #[test]
    fn an_unreadable_file_warns_and_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&agent).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join("AGENTS.md"), [0xff, 0xfe]).unwrap();

        let mut diagnostics = Diagnostics::new();
        let files = discover(&agent, &cwd, &mut diagnostics).unwrap();

        assert!(contents_under(&files, temp.path()).is_empty());
        let warning = diagnostics.messages().join("\n");
        assert!(warning.contains("cannot read context file"));
        assert!(warning.contains("skipping"));
    }

    #[test]
    fn an_agent_path_that_is_not_a_directory_is_a_config_error() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        fs::write(&agent, "not a directory").unwrap();

        let mut diagnostics = Diagnostics::new();
        let err = discover(&agent, temp.path(), &mut diagnostics).unwrap_err();

        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("is not a directory"));
    }

    #[test]
    fn render_puts_the_header_and_blocks_with_blank_lines() {
        let files = vec![
            ContextFile {
                path: PathBuf::from("/a/AGENTS.md"),
                content: "One.\n".to_string(),
            },
            ContextFile {
                path: PathBuf::from("/b/CLAUDE.md"),
                content: "Two.\nThree.\n".to_string(),
            },
        ];

        assert_eq!(
            render(&files),
            "Project-specific instructions and guidelines:\n\
             \n\
             <project_instructions path=\"/a/AGENTS.md\">\n\
             One.\n\
             </project_instructions>\n\
             \n\
             <project_instructions path=\"/b/CLAUDE.md\">\n\
             Two.\n\
             Three.\n\
             </project_instructions>"
        );
    }

    #[test]
    fn render_without_files_is_just_the_header() {
        assert_eq!(render(&[]), "Project-specific instructions and guidelines:");
    }
}
