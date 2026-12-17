//! Reading files below the directories picro is allowed to show.
//!
//! This is the part of the Web UI that can read the user's disk, so the rules are
//! explicit and narrow:
//!
//! - A path is only readable if its **canonical** form is below an allowed root.
//!   Canonicalising first is what stops a symlink from carrying a request out of
//!   the project: `project/link -> /etc` looks harmless as a string and is not.
//! - Path segments are decoded once and rejected if they contain `..`, a NUL, or a
//!   backslash, so an encoded traversal never reaches the filesystem.
//! - Only reading is implemented. Writing, uploading, and deleting are separate
//!   problems with their own failure modes and are not part of this slice.
//!
//! The allowed roots are the working directories of the sessions this server
//! knows about. A request cannot name a root; it can only name a path inside one.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The largest file whose contents are returned.
///
/// A preview is meant for reading, and a larger file costs the server's memory and
/// the browser's while telling the user nothing a download would not. The limit is
/// per file and generous for source code.
pub const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;

/// How many entries one directory listing returns.
pub const MAX_DIRECTORY_ENTRIES: usize = 2000;

/// How many entries the file index holds.
pub const MAX_INDEX_ENTRIES: usize = 20_000;

/// Directories a file index skips.
///
/// These are build output and dependency trees: large, generated, and never what
/// someone is looking for in a file tree. Skipping them by name is what keeps the
/// index bounded in a project with a `node_modules`.
const IGNORED_DIRECTORIES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".cache",
    ".cargo-shared-target",
];

/// What a file is, as far as a preview is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Text, returned as UTF-8.
    Text,
    /// A binary file: named by its extension, but its bytes are not returned.
    Binary,
}

/// A path the request asked for, resolved against an allowed root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The canonical path, guaranteed to be below `root`.
    pub path: PathBuf,
    /// The root it was found under.
    pub root: PathBuf,
    /// The path below the root, for display and the tree's keys.
    pub relative: String,
}

/// Why a path could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The request named a path that escapes its root.
    OutsideRoots,
    /// Nothing is there.
    Missing,
    /// The path exists but is not readable.
    Unreadable(String),
    /// A file too large to preview.
    TooLarge { size: u64, limit: u64 },
    /// A symlink whose target is outside the roots.
    EscapingLink,
}

impl Refused {
    /// The message the page shows.
    pub fn message(&self) -> String {
        match self {
            Self::OutsideRoots => "that path is outside the folders picro may read".to_string(),
            Self::Missing => "no such file or directory".to_string(),
            Self::Unreadable(reason) => format!("cannot read that path: {reason}"),
            Self::TooLarge { size, limit } => {
                format!("the file is {size} bytes; previews stop at {limit}")
            }
            Self::EscapingLink => {
                "that path is a link to somewhere outside the folders picro may read".to_string()
            }
        }
    }

    /// A short, stable code for the page to branch on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::OutsideRoots => "outside_roots",
            Self::Missing => "not_found",
            Self::Unreadable(_) => "unreadable",
            Self::TooLarge { .. } => "too_large",
            Self::EscapingLink => "escaping_link",
        }
    }
}

/// The directories this server may read, in the order they are tried.
///
/// The list is the working directory of every live session plus the server's own,
/// which is what makes "a file from the project I am chatting about" reachable and
/// everything else not.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    roots: Vec<PathBuf>,
}

impl Roots {
    pub fn new(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut canonical: Vec<PathBuf> = Vec::new();
        for root in roots {
            // A root that cannot be canonicalised cannot be compared against a
            // canonical candidate, so it is dropped rather than compared loosely.
            let Ok(root) = std::fs::canonicalize(&root) else {
                continue;
            };
            if !root.is_dir() || canonical.contains(&root) {
                continue;
            }
            canonical.push(root);
        }
        // Longest first: a nested project must be matched before its parent, or
        // the relative path would name the wrong root.
        canonical.sort_by_key(|root| std::cmp::Reverse(root.as_os_str().len()));
        Self { roots: canonical }
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Every root, longest first.
    pub fn as_slice(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Find the root a canonical path belongs to.
    fn root_of(&self, canonical: &Path) -> Option<&PathBuf> {
        self.roots.iter().find(|root| canonical.starts_with(root))
    }
}

/// Resolve a request path to a real file below an allowed root.
///
/// `requested` is the path as the client sent it, decoded once. A relative path is
/// resolved against `default_root`; an absolute one is accepted only if it lands
/// inside some allowed root, which is what lets the file tree pass its own keys
/// back without the page having to know which root they belong to.
pub fn resolve(roots: &Roots, default_root: &Path, requested: &str) -> Result<Resolved, Refused> {
    let (relative, absolute) = sanitise(requested)?;

    // Where a path can point.
    //
    // A request path is written the way the page knows the file: the file tree
    // keys its entries by the path below its own project, so `Cargo.toml` means
    // "below the open project". A client that knows the absolute path sends
    // that instead, and the two are indistinguishable in a URL — `tmp/x` is
    // either a folder called `tmp` inside the project or `/tmp/x`. So both are
    // tried: every root first, then the absolute path. Nothing is loosened by
    // this, because whichever candidate wins still has to land inside a root.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if absolute {
        candidates.push(Path::new("/").join(&relative));
    } else {
        candidates.push(default_root.join(&relative));
        for root in roots.as_slice() {
            if root != default_root {
                candidates.push(root.join(&relative));
            }
        }
        candidates.push(Path::new("/").join(&relative));
    }

    let mut missing = false;
    let mut refusal: Option<Refused> = None;
    for candidate in candidates {
        match resolve_candidate(roots, &candidate) {
            Ok(resolved) => return Ok(resolved),
            // Missing under one root says nothing about another, so the search
            // goes on; the other refusals are remembered in case nothing wins.
            Err(Refused::Missing) => missing = true,
            Err(other) => refusal = refusal.or(Some(other)),
        }
    }
    Err(match refusal {
        // A path that existed somewhere but was refused is worth saying so,
        // even when another candidate was simply missing.
        Some(other) => other,
        None if missing => Refused::Missing,
        None => Refused::Missing,
    })
}

/// Resolve one candidate path, checking it lies inside a root.
fn resolve_candidate(roots: &Roots, candidate: &Path) -> Result<Resolved, Refused> {
    // A link is followed here, so what is checked below is where the path really
    // goes — the only check that survives a symlink pointing out of the project.
    let canonical = match std::fs::canonicalize(candidate) {
        Ok(canonical) => canonical,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Distinguish "nothing there" from "a link to nothing readable".
            return Err(if is_escaping_link(roots, candidate) {
                Refused::EscapingLink
            } else {
                Refused::Missing
            });
        }
        Err(err) => return Err(Refused::Unreadable(err.to_string())),
    };

    let Some(root) = roots.root_of(&canonical) else {
        // The path exists and is outside every root: either a traversal that
        // resolved or a symlink that left the project. Both are refusals.
        return Err(if candidate != canonical {
            Refused::EscapingLink
        } else {
            Refused::OutsideRoots
        });
    };

    let relative = canonical
        .strip_prefix(root)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();

    Ok(Resolved {
        path: canonical,
        root: root.clone(),
        relative,
    })
}

/// The allowed root a requested project folder names.
///
/// The folder is canonicalised first, so a link to somewhere else is refused
/// rather than silently granting the folder it points at.
pub fn narrow(roots: &Roots, cwd: &str) -> Result<PathBuf, Refused> {
    let canonical = match std::fs::canonicalize(cwd) {
        Ok(canonical) => canonical,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(Refused::Missing),
        Err(err) => return Err(Refused::Unreadable(err.to_string())),
    };
    if !canonical.is_dir() {
        return Err(Refused::Unreadable(
            "that path is not a directory".to_string(),
        ));
    }
    roots
        .root_of(&canonical)
        .cloned()
        .ok_or(Refused::OutsideRoots)
}

/// Whether a path that does not exist is a link pointing outside the roots.
fn is_escaping_link(roots: &Roots, candidate: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(candidate) else {
        return false;
    };
    if !metadata.file_type().is_symlink() {
        return false;
    }
    match std::fs::read_link(candidate) {
        Ok(target) => {
            let target = if target.is_absolute() {
                target
            } else {
                candidate.parent().unwrap_or(Path::new("/")).join(target)
            };
            std::fs::canonicalize(&target)
                .map(|canonical| roots.root_of(&canonical).is_none())
                .unwrap_or(true)
        }
        Err(_) => true,
    }
}

/// Reject a request path that could escape, before touching the filesystem.
///
/// Decoding happens once, in the caller: a second decode would let `%252e%252e`
/// through as `..` after this check.
fn sanitise(requested: &str) -> Result<(PathBuf, bool), Refused> {
    if requested.contains('\0') || requested.contains('\\') {
        return Err(Refused::OutsideRoots);
    }
    // Whether the request was written as an absolute path. It is reported
    // rather than forced: the segments are joined without it, so the caller can
    // try the path relative to a root as well.
    let absolute = requested.starts_with('/');
    let mut path = PathBuf::new();
    for segment in requested.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return Err(Refused::OutsideRoots),
            segment => path.push(segment),
        }
    }
    Ok((path, absolute))
}

/// One entry of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// The path below the root, which the tree uses as its key.
    pub path: String,
    pub is_dir: bool,
    /// A link whose target is outside the roots, shown but not openable.
    pub escaping: bool,
    pub size: u64,
}

/// List a directory, refusing one that is not readable.
pub fn list(roots: &Roots, resolved: &Resolved) -> Result<Vec<Entry>, Refused> {
    let read = std::fs::read_dir(&resolved.path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => Refused::Missing,
        std::io::ErrorKind::PermissionDenied => {
            Refused::Unreadable("permission denied".to_string())
        }
        _ => Refused::Unreadable(err.to_string()),
    })?;

    let mut entries = Vec::new();
    for entry in read.take(MAX_DIRECTORY_ENTRIES) {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if resolved.relative.is_empty() {
            name.clone()
        } else {
            format!("{}/{name}", resolved.relative)
        };
        let child = entry.path();

        // Following the link decides the entry's type and whether it may be
        // opened; a broken link is listed but not openable.
        let (is_dir, size, escaping) = match std::fs::metadata(&child) {
            Ok(metadata) => {
                let is_dir = metadata.is_dir();
                let escaping = std::fs::canonicalize(&child)
                    .map(|canonical| roots.root_of(&canonical).is_none())
                    .unwrap_or(true);
                (is_dir, metadata.len(), escaping)
            }
            Err(_) => {
                let is_link = std::fs::symlink_metadata(&child)
                    .map(|metadata| metadata.file_type().is_symlink())
                    .unwrap_or(false);
                (false, 0, is_link)
            }
        };

        entries.push(Entry {
            name,
            path,
            is_dir,
            escaping,
            size,
        });
    }

    // Directories first, then names: the order a file tree is read in.
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(entries)
}

/// A file's contents, when it is text small enough to show.
pub fn read(_roots: &Roots, resolved: &Resolved) -> Result<FileContents, Refused> {
    let metadata = std::fs::metadata(&resolved.path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => Refused::Missing,
        _ => Refused::Unreadable(err.to_string()),
    })?;
    if metadata.is_dir() {
        return Err(Refused::Unreadable("that path is a directory".to_string()));
    }
    if metadata.len() > MAX_PREVIEW_BYTES {
        return Err(Refused::TooLarge {
            size: metadata.len(),
            limit: MAX_PREVIEW_BYTES,
        });
    }

    let bytes = std::fs::read(&resolved.path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => Refused::Missing,
        _ => Refused::Unreadable(err.to_string()),
    })?;

    let kind = classify(&bytes);
    if kind == Kind::Binary {
        return Ok(FileContents {
            kind,
            text: None,
            size: metadata.len(),
            language: language_of(&resolved.path).map(str::to_string),
        });
    }

    // A file that is not valid UTF-8 is shown as binary rather than lossily
    // converted, which would replace the very bytes the user is inspecting.
    match String::from_utf8(bytes) {
        Ok(text) => Ok(FileContents {
            kind: Kind::Text,
            text: Some(text),
            size: metadata.len(),
            language: language_of(&resolved.path).map(str::to_string),
        }),
        Err(_) => Ok(FileContents {
            kind: Kind::Binary,
            text: None,
            size: metadata.len(),
            language: language_of(&resolved.path).map(str::to_string),
        }),
    }
}

/// A file's readable form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContents {
    pub kind: Kind,
    /// Present only for text.
    pub text: Option<String>,
    pub size: u64,
    /// A hint for the editor's highlighting.
    pub language: Option<String>,
}

/// Whether a byte sample looks like text.
///
/// A NUL byte is the giveaway: source files never contain one, and a binary
/// almost always does in its first bytes.
fn classify(bytes: &[u8]) -> Kind {
    if bytes.iter().take(8000).any(|byte| *byte == 0) {
        Kind::Binary
    } else {
        Kind::Text
    }
}

/// The language a preview should highlight as, from the extension.
pub fn language_of(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    // File names that are their own language come first: they usually have no
    // extension, so a lookup by extension would return before reaching them.
    match name.as_str() {
        "dockerfile" => return Some("dockerfile"),
        "makefile" => return Some("makefile"),
        ".env" => return Some("bash"),
        _ => {}
    }
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    Some(match extension.as_str() {
        "rs" => "rust",
        "ts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "json" => "json",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "py" => "python",
        "go" => "go",
        "java" => "java",
        "css" => "css",
        "html" | "htm" => "markup",
        "xml" => "markup",
        "diff" | "patch" => "diff",
        _ => return None,
    })
}

/// The file tree of a root, as the page renders it.
///
/// The walk skips build output and dependency directories and stops at
/// [`MAX_INDEX_ENTRIES`], so a project with a large `node_modules` costs no more
/// than one without.
pub fn index(root: &Path) -> Vec<Value> {
    let mut entries = Vec::new();
    let walker = walkdir::WalkDir::new(root)
        .max_depth(12)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if !entry.file_type().is_dir() {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            !IGNORED_DIRECTORIES.contains(&name.as_ref())
        });

    for entry in walker.flatten() {
        if entries.len() >= MAX_INDEX_ENTRIES {
            break;
        }
        if entry.path() == root {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let path = relative.to_string_lossy().replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        entries.push(json!({
            "path": path,
            "name": entry.file_name().to_string_lossy(),
            "isDir": entry.file_type().is_dir(),
        }));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project with a source file, a subdirectory, and a binary.
    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("README.md"), "# hi\n").unwrap();
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        dir
    }

    fn roots_of(project: &Path) -> (Roots, PathBuf) {
        let canonical = std::fs::canonicalize(project).unwrap();
        (Roots::new([canonical.clone()]), canonical)
    }

    #[test]
    fn a_file_inside_the_root_resolves() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let resolved = resolve(&roots, &root, "src/main.rs").expect("resolved");
        assert_eq!(resolved.relative, "src/main.rs");
        assert_eq!(resolved.root, root);
        assert!(resolved.path.ends_with("src/main.rs"));
    }

    #[test]
    fn traversal_is_refused_before_the_filesystem_is_touched() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        for path in [
            "../etc/passwd",
            "src/../../etc/passwd",
            "./../secret",
            "a/../../../b",
        ] {
            assert_eq!(
                resolve(&roots, &root, path),
                Err(Refused::OutsideRoots),
                "{path}"
            );
        }
    }

    #[test]
    fn an_absolute_path_outside_every_root_is_refused() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let outside = tempfile::tempdir().unwrap();
        let requested = outside.path().join("secret.txt");
        std::fs::write(&requested, "secret").unwrap();

        let refused = resolve(&roots, &root, &requested.to_string_lossy()).unwrap_err();
        assert_eq!(refused, Refused::OutsideRoots);
        assert_eq!(refused.code(), "outside_roots");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_project_is_refused() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();

        // The path is inside the project as a string and outside it in fact.
        let refused = resolve(&roots, &root, "escape/secret.txt").unwrap_err();
        assert_eq!(refused, Refused::EscapingLink);

        let refused = resolve(&roots, &root, "escape").unwrap_err();
        assert_eq!(refused, Refused::EscapingLink);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_the_project_is_allowed() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        std::os::unix::fs::symlink(dir.path().join("src/main.rs"), dir.path().join("alias.rs"))
            .unwrap();

        let resolved = resolve(&roots, &root, "alias.rs").expect("resolved");
        assert!(resolved.path.ends_with("src/main.rs"), "{resolved:?}");
    }

    #[test]
    fn a_path_that_does_not_exist_is_missing_rather_than_outside() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        assert_eq!(resolve(&roots, &root, "nope.txt"), Err(Refused::Missing));
    }

    #[test]
    fn a_backslash_or_nul_in_a_path_is_refused() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        assert_eq!(resolve(&roots, &root, "a\\b"), Err(Refused::OutsideRoots));
        assert_eq!(resolve(&roots, &root, "a\0b"), Err(Refused::OutsideRoots));
    }

    #[test]
    fn a_directory_lists_directories_first() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let resolved = resolve(&roots, &root, "").expect("the root itself");
        let entries = list(&roots, &resolved).expect("listed");

        let names = entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names[0], "src", "a directory sorts first");
        assert!(entries[0].is_dir);
        // Every child carries the path below the root, which the tree keys on.
        let main = entries.iter().find(|entry| entry.name == "src").unwrap();
        assert_eq!(main.path, "src");
    }

    #[cfg(unix)]
    #[test]
    fn a_listing_marks_an_escaping_link() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();

        let resolved = resolve(&roots, &root, "").expect("the root");
        let entries = list(&roots, &resolved).expect("listed");
        let escape = entries
            .iter()
            .find(|entry| entry.name == "escape")
            .expect("listed");
        assert!(escape.escaping, "the link points outside the roots");
    }

    #[test]
    fn a_text_file_comes_back_with_its_language() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let resolved = resolve(&roots, &root, "src/main.rs").expect("resolved");
        let contents = read(&roots, &resolved).expect("read");

        assert_eq!(contents.kind, Kind::Text);
        assert_eq!(contents.text.as_deref(), Some("fn main() {}\n"));
        assert_eq!(contents.language.as_deref(), Some("rust"));
    }

    #[test]
    fn a_binary_file_is_named_but_not_returned() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let resolved = resolve(&roots, &root, "blob.bin").expect("resolved");
        let contents = read(&roots, &resolved).expect("read");

        assert_eq!(contents.kind, Kind::Binary);
        assert!(contents.text.is_none(), "a binary's bytes are not sent");
        assert_eq!(contents.size, 4);
    }

    #[test]
    fn a_file_over_the_limit_is_refused_with_its_size() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        std::fs::write(
            dir.path().join("big.txt"),
            vec![b'a'; MAX_PREVIEW_BYTES as usize + 1],
        )
        .unwrap();

        let resolved = resolve(&roots, &root, "big.txt").expect("resolved");
        let refused = read(&roots, &resolved).unwrap_err();
        match refused {
            Refused::TooLarge { size, limit } => {
                assert!(size > limit);
                assert_eq!(limit, MAX_PREVIEW_BYTES);
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }
    }

    #[test]
    fn reading_a_directory_is_refused() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        let resolved = resolve(&roots, &root, "src").expect("resolved");
        assert!(matches!(
            read(&roots, &resolved),
            Err(Refused::Unreadable(_))
        ));
    }

    #[test]
    fn a_non_utf8_file_is_treated_as_binary() {
        let dir = project();
        let (roots, root) = roots_of(dir.path());
        // No NUL, but not valid UTF-8 either.
        std::fs::write(dir.path().join("latin1.txt"), [0xE9, 0xE8, 0xEA]).unwrap();

        let resolved = resolve(&roots, &root, "latin1.txt").expect("resolved");
        let contents = read(&roots, &resolved).expect("read");
        assert_eq!(contents.kind, Kind::Binary);
        assert!(contents.text.is_none());
    }

    #[test]
    fn the_index_skips_build_output() {
        let dir = project();
        std::fs::create_dir_all(dir.path().join("node_modules/pkg")).unwrap();
        std::fs::write(dir.path().join("node_modules/pkg/index.js"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::write(dir.path().join("target/debug/x"), "x").unwrap();

        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entries = index(&root);
        let paths = entries
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths.contains(&"src/main.rs".to_string()), "{paths:?}");
        assert!(
            !paths.iter().any(|path| path.starts_with("node_modules")),
            "{paths:?}"
        );
        assert!(
            !paths.iter().any(|path| path.starts_with("target")),
            "{paths:?}"
        );
    }

    #[test]
    fn the_index_names_directories() {
        let dir = project();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entries = index(&root);
        let src = entries
            .iter()
            .find(|entry| entry["path"] == json!("src"))
            .expect("src");
        assert_eq!(src["isDir"], json!(true));
    }

    #[test]
    fn a_nested_root_wins_over_its_parent() {
        let parent = tempfile::tempdir().unwrap();
        let nested = parent.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("file.txt"), "x").unwrap();

        let canonical_parent = std::fs::canonicalize(parent.path()).unwrap();
        let canonical_nested = std::fs::canonicalize(&nested).unwrap();
        let roots = Roots::new([canonical_parent, canonical_nested.clone()]);

        // The file belongs to the nested root, so its relative path is not
        // `nested/file.txt` under the parent.
        let resolved = resolve(&roots, &canonical_nested, "file.txt").expect("resolved");
        assert_eq!(resolved.root, canonical_nested);
        assert_eq!(resolved.relative, "file.txt");
    }

    #[test]
    fn a_root_that_does_not_exist_is_dropped() {
        let roots = Roots::new([PathBuf::from("/nonexistent/root")]);
        assert!(roots.is_empty());
    }

    #[test]
    fn the_language_hint_covers_real_files() {
        assert_eq!(language_of(Path::new("a/b.rs")), Some("rust"));
        assert_eq!(language_of(Path::new("Dockerfile")), Some("dockerfile"));
        assert_eq!(language_of(Path::new(".env")), Some("bash"));
        assert_eq!(language_of(Path::new("x.unknown")), None);
    }
}
