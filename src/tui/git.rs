//! Lightweight git branch discovery for the footer (spec section 11.11.3).
//!
//! Only local files are read: the nearest `.git/HEAD` found by walking up from
//! the working directory, following the `gitdir:` pointer that worktrees and
//! submodules write. No process is spawned and no network is used. Every
//! failure (not a repository, unreadable or oversized file, detached HEAD that
//! cannot be shortened) returns `None`, so a missing or broken checkout never
//! delays or breaks startup.

use std::fs;
use std::path::{Path, PathBuf};

/// Ignore HEAD/pointer files larger than this; real ones are a few dozen bytes.
const MAX_HEAD_BYTES: u64 = 4_096;

/// Stop walking up after this many directories.
const MAX_DEPTH: usize = 64;

/// Short hash shown for a detached HEAD.
const SHORT_HASH_LEN: usize = 7;

/// The current branch name, a short hash for a detached HEAD, or `None`.
pub fn branch(cwd: &Path) -> Option<String> {
    let head = head_path(cwd)?;
    parse_head(&read_small(&head)?)
}

/// Find the `HEAD` file of the repository containing `cwd`.
fn head_path(cwd: &Path) -> Option<PathBuf> {
    let mut current = Some(cwd);
    for _ in 0..MAX_DEPTH {
        let dir = current?;
        let candidate = dir.join(".git");
        if let Ok(metadata) = fs::metadata(&candidate) {
            if metadata.is_dir() {
                return Some(candidate.join("HEAD"));
            }
            if metadata.is_file() {
                let pointer = worktree_gitdir(&candidate)?;
                let gitdir = if pointer.is_absolute() {
                    pointer
                } else {
                    dir.join(pointer)
                };
                return Some(gitdir.join("HEAD"));
            }
        }
        current = dir.parent();
    }
    None
}

/// Read the `gitdir: <path>` line of a `.git` file.
fn worktree_gitdir(path: &Path) -> Option<PathBuf> {
    let text = read_small(path)?;
    let line = text.lines().next()?.trim();
    let target = line.strip_prefix("gitdir:")?.trim();
    (!target.is_empty()).then(|| PathBuf::from(target))
}

/// Read a small UTF-8 file, refusing anything unusually large.
fn read_small(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > MAX_HEAD_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// Parse a HEAD file: `ref: refs/heads/main` or a detached commit hash.
pub fn parse_head(text: &str) -> Option<String> {
    let text = text.trim();
    if let Some(reference) = text.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.strip_prefix("refs/"))?;
        let usable = !name.is_empty() && !name.ends_with('/');
        return usable.then(|| name.to_string());
    }

    let hash = text.split_whitespace().next()?;
    let is_hex = hash.chars().all(|c| c.is_ascii_hexdigit());
    (hash.len() >= SHORT_HASH_LEN && is_hex).then(|| hash[..SHORT_HASH_LEN].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with_head(head: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), head).unwrap();
        root
    }

    #[test]
    fn a_branch_reference_becomes_the_branch_name() {
        let root = repo_with_head("ref: refs/heads/main\n");
        assert_eq!(branch(root.path()), Some("main".to_string()));

        let nested = root.path().join("src").join("app");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(branch(&nested), Some("main".to_string()));
    }

    #[test]
    fn a_detached_head_becomes_a_short_hash() {
        let root = repo_with_head("0123456789abcdef0123456789abcdef01234567\n");
        assert_eq!(branch(root.path()), Some("0123456".to_string()));
    }

    #[test]
    fn invalid_or_missing_heads_are_ignored() {
        assert_eq!(parse_head(""), None);
        assert_eq!(parse_head("ref: refs/heads/"), None);
        assert_eq!(parse_head("ref: refs/tags/"), None);
        assert_eq!(parse_head("not a reference"), None);
        assert_eq!(parse_head("abc"), None);
        assert_eq!(parse_head("00 11"), None);
        assert_eq!(parse_head("ref: refs/tags/v1"), Some("tags/v1".to_string()));

        let empty = tempfile::tempdir().unwrap();
        assert_eq!(branch(empty.path()), None);
        // A directory that cannot be a repository is treated as "no repo".
        let file = empty.path().join("not-a-dir");
        fs::write(&file, "x").unwrap();
        assert_eq!(branch(&file), None);
    }

    #[test]
    fn a_worktree_gitdir_pointer_is_followed() {
        let root = tempfile::tempdir().unwrap();
        let worktree = root.path().join("worktree");
        let gitdir = root
            .path()
            .join("repo")
            .join(".git")
            .join("worktrees")
            .join("wt");
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();

        assert_eq!(branch(&worktree), Some("topic".to_string()));

        // A relative pointer resolves against the directory holding `.git`.
        fs::write(worktree.join(".git"), "gitdir: ../repo/.git/worktrees/wt\n").unwrap();
        assert_eq!(branch(&worktree), Some("topic".to_string()));

        // Malformed pointers never panic and never report a branch.
        fs::write(worktree.join(".git"), "nonsense\n").unwrap();
        assert_eq!(branch(&worktree), None);
    }
}
