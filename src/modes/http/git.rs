//! Read-only Git state for the Web UI: status, diff, and worktrees.
//!
//! pi-web's page reads three answers — `GET /api/git/status`, `GET /api/git/diff`
//! and `GET /api/worktrees` — and picro now serves them. This slice is **read
//! only**: nothing here creates a commit, stages a file, or makes a worktree.
//!
//! The work is done by the user's own `git`, not by a library, for the same
//! reason pi-web does it: the answers then match what the user sees in a shell,
//! including their filters, their hooks' output, and their Git version. The cost
//! is that a missing `git` has to read as "not a repository" rather than as an
//! error, which is what [`run`] returning `None` means.
//!
//! The security boundary matches the file routes: `cwd` and the file whose diff
//! is asked for must resolve inside one of the folders this server may read
//! (`files::Roots`), so a request cannot ask about a repository it was never
//! shown. A worktree's folder is reported as a path, never read: the list is the
//! answer, and picro does not open those folders.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use tokio::process::Command;

use super::AppState;
use super::api::{self, json_response};
use super::files;

/// How long one `git` invocation may take.
///
/// A status on a huge repository is the slow case, and ten seconds is long
/// enough for it while still bounding a request that hangs on a lock.
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

/// The largest stdout a command may produce.
///
/// Same figure pi-web uses: a diff bigger than this is not shown rather than
/// shipped to the browser.
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

/// The largest file whose diff is synthesized for an untracked file.
const MAX_UNTRACKED_BYTES: u64 = files::MAX_PREVIEW_BYTES;

/// Query for the three Git routes.
#[derive(Debug, Default, serde::Deserialize)]
pub struct GitQuery {
    /// The project folder the answer is about.
    #[serde(default)]
    cwd: Option<String>,
    /// The file a diff is asked for, for `/api/git/diff`.
    #[serde(default)]
    path: Option<String>,
}

/// `GET /api/git/status?cwd=` — branch, changed files, and line totals.
pub async fn status_route(
    State(state): State<AppState>,
    Query(query): Query<GitQuery>,
) -> Response {
    let folder = match project_folder(&state, query.cwd.as_deref()) {
        Ok(folder) => folder,
        Err(response) => return response,
    };
    json_response(StatusCode::OK, status_of(&folder).await)
}

/// `GET /api/git/diff?cwd=&path=` — the patch of one file.
pub async fn diff_route(State(state): State<AppState>, Query(query): Query<GitQuery>) -> Response {
    let folder = match project_folder(&state, query.cwd.as_deref()) {
        Ok(folder) => folder,
        Err(response) => return response,
    };
    let requested = query.path.as_deref().map(str::trim).unwrap_or_default();
    if requested.is_empty() {
        return api::error_with_code(StatusCode::BAD_REQUEST, "path is required", "path_missing");
    }
    // The file has to be one picro may read: the diff of a file outside the
    // allowed folders would be a way to read it.
    let (roots, _) = api::file_roots(&state);
    let resolved = match files::resolve(&roots, &folder, requested) {
        Ok(resolved) => resolved,
        Err(refused) => return refused_response(&refused),
    };

    json_response(StatusCode::OK, diff_of(&folder, &resolved.path).await)
}

/// `GET /api/worktrees?cwd=` — the project's own worktrees, read only.
pub async fn worktrees_route(
    State(state): State<AppState>,
    Query(query): Query<GitQuery>,
) -> Response {
    let folder = match project_folder(&state, query.cwd.as_deref()) {
        Ok(folder) => folder,
        Err(response) => return response,
    };
    json_response(StatusCode::OK, worktrees_of(&folder).await)
}

/// The folder a Git request is about, or the response that refuses it.
///
/// The same rule as the file routes: the folder is canonicalised first and then
/// has to be inside a root this server may read, so a symlink cannot carry a
/// request to a repository the user never opened.
fn project_folder(state: &AppState, cwd: Option<&str>) -> Result<PathBuf, Response> {
    let requested = cwd.map(str::trim).unwrap_or_default();
    if requested.is_empty() {
        return Err(api::error_with_code(
            StatusCode::BAD_REQUEST,
            "cwd is required",
            "cwd_missing",
        ));
    }
    let (roots, _) = api::file_roots(state);
    if roots.is_empty() {
        return Err(api::error_with_code(
            StatusCode::NOT_FOUND,
            "no folder is open for this server yet",
            "not_found",
        ));
    }
    let canonical = match std::fs::canonicalize(requested) {
        Ok(canonical) => canonical,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(api::error_with_code(
                StatusCode::NOT_FOUND,
                "no such folder",
                "not_found",
            ));
        }
        Err(err) => {
            return Err(api::error_with_code(
                StatusCode::BAD_REQUEST,
                format!("cannot read that folder: {err}"),
                "unreadable",
            ));
        }
    };
    if !canonical.is_dir() {
        return Err(api::error_with_code(
            StatusCode::BAD_REQUEST,
            "that path is not a directory",
            "unreadable",
        ));
    }
    if !roots
        .as_slice()
        .iter()
        .any(|root| canonical.starts_with(root))
    {
        return Err(api::error_with_code(
            StatusCode::FORBIDDEN,
            files::Refused::OutsideRoots.message(),
            files::Refused::OutsideRoots.code(),
        ));
    }
    Ok(canonical)
}

fn refused_response(refused: &files::Refused) -> Response {
    let status = match refused {
        files::Refused::Missing => StatusCode::NOT_FOUND,
        files::Refused::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
        files::Refused::OutsideRoots | files::Refused::EscapingLink => StatusCode::FORBIDDEN,
        files::Refused::Unreadable(_) => StatusCode::BAD_REQUEST,
    };
    api::error_with_code(status, refused.message(), refused.code())
}

/// Run one `git` command in `dir`, returning its stdout.
///
/// `None` means "no usable answer": git is missing, the command failed (a folder
/// that is not a repository, an empty repository with no `HEAD`), it timed out,
/// or it produced more output than [`MAX_OUTPUT`]. Every caller treats that as a
/// negative answer rather than an error, which is what keeps a non-repository
/// folder a normal case.
async fn run(dir: &Path, args: &[&str], max: usize) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    // `core.fsmonitor=false`: a background fsmonitor would outlive the request
    // and keep touching the user's repository after the page is gone.
    // `core.quotepath=false` keeps non-ASCII paths literal in the output, which
    // is how the browser keys them.
    command.args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"]);
    command.args(args);
    command
        .env("LC_ALL", "C")
        // The queries are reads: they must not take a lock they do not need, or
        // a status would block while the user has an editor open mid-rebase.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = command.spawn().ok()?;
    let output = tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() || output.stdout.len() > max {
        return None;
    }
    Some(output.stdout)
}

/// The shape a folder that is not a repository answers with.
fn not_a_repository() -> Value {
    json!({
        "isGitRepository": false,
        "repositoryRoot": null,
        "branch": null,
        "files": [],
        "additions": 0,
        "deletions": 0,
    })
}

/// The top level of the repository containing `dir`, if any.
async fn repository_root(dir: &Path) -> Option<PathBuf> {
    let out = run(dir, &["rev-parse", "--show-toplevel"], 4096).await?;
    let text = String::from_utf8_lossy(&out).trim().to_string();
    if text.is_empty() {
        return None;
    }
    let root = PathBuf::from(text);
    Some(std::fs::canonicalize(&root).unwrap_or(root))
}

/// The branch `HEAD` names, or `None` for a detached `HEAD`.
async fn branch_of(dir: &Path) -> Option<String> {
    let out = run(dir, &["rev-parse", "--abbrev-ref", "HEAD"], 4096).await?;
    let name = String::from_utf8_lossy(&out).trim().to_string();
    if name.is_empty() || name == "HEAD" {
        None
    } else {
        Some(name)
    }
}

/// One entry of `git status --porcelain=v1 -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The path below the repository root.
    pub path: String,
    /// The index column of the porcelain record.
    pub index: char,
    /// The worktree column.
    pub worktree: char,
    /// The old path of a rename or copy.
    pub original: Option<String>,
}

/// The two-letter status of a change, as pi-web's page names it.
///
/// The order of the checks is what makes a conflict a conflict: `DD` contains a
/// `D` and `UU` contains neither `A` nor `R`, so the conflict test has to come
/// first. `??` is untracked, which is the only two-question-mark record.
pub fn classify(index: char, worktree: char) -> &'static str {
    if index == '?' && worktree == '?' {
        return "untracked";
    }
    if index == 'U' || worktree == 'U' || matches!((index, worktree), ('D', 'D') | ('A', 'A')) {
        return "conflict";
    }
    if index == 'D' || worktree == 'D' {
        return "deleted";
    }
    if matches!(index, 'R' | 'C') || matches!(worktree, 'R' | 'C') {
        return "renamed";
    }
    if index == 'A' || worktree == 'A' {
        return "added";
    }
    "modified"
}

/// Parse `git status --porcelain=v1 -z` output.
///
/// The `-z` form is NUL-terminated with `XY path` records; a rename or copy adds
/// one more NUL-terminated field carrying the original path. Splitting on NUL is
/// therefore the whole parser, and it keeps a path with a newline or a quote in
/// it intact — which the quoted non-`-z` form would not.
fn parse_status(bytes: &[u8]) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut fields = bytes.split(|byte| *byte == 0);
    while let Some(field) = fields.next() {
        // An empty trailing field, or a record that is not shaped like one.
        if field.len() < 4 || field[2] != b' ' {
            continue;
        }
        let index = field[0] as char;
        let worktree = field[1] as char;
        let path = String::from_utf8_lossy(&field[3..]).into_owned();
        let original = if matches!(index, 'R' | 'C') || matches!(worktree, 'R' | 'C') {
            fields
                .next()
                .map(|rest| String::from_utf8_lossy(rest).into_owned())
                .filter(|rest| !rest.is_empty())
        } else {
            None
        };
        changes.push(Change {
            path,
            index,
            worktree,
            original,
        });
    }
    changes
}

/// Count the lines of an untracked file, or `0` when it is not countable.
///
/// An untracked file has no diff against `HEAD`: its whole content is new. The
/// line count is what the totals add for it, so a large or binary file counts as
/// nothing rather than being read into the server's memory.
fn untracked_lines(path: &Path) -> u64 {
    let Ok(metadata) = std::fs::metadata(path) else {
        return 0;
    };
    if !metadata.is_file() || metadata.len() > MAX_UNTRACKED_BYTES {
        return 0;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    if bytes.is_empty() || bytes.contains(&0) {
        return 0;
    }
    let text = String::from_utf8_lossy(&bytes);
    let ending = text.ends_with('\n');
    let count = text.split('\n').count();
    let lines = if ending { count - 1 } else { count };
    lines as u64
}

/// Sum the `--numstat` columns of a diff.
fn sum_numstat(text: &str) -> (u64, u64) {
    let mut additions = 0;
    let mut deletions = 0;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let mut columns = line.split('\t');
        let added = columns.next().unwrap_or_default();
        let removed = columns.next().unwrap_or_default();
        // A binary file reports `-` in both columns: it has no line counts.
        if let Ok(count) = added.parse::<u64>() {
            additions += count;
        }
        if let Ok(count) = removed.parse::<u64>() {
            deletions += count;
        }
    }
    (additions, deletions)
}

/// The status answer for one project folder.
async fn status_of(cwd: &Path) -> Value {
    let Some(root) = repository_root(cwd).await else {
        return not_a_repository();
    };

    let changes = run(
        &root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        MAX_OUTPUT,
    )
    .await
    .map(|bytes| parse_status(&bytes))
    .unwrap_or_default();

    // Only files below the project are listed: the panel is about this folder,
    // not about every sibling the repository happens to contain.
    let mut files = Vec::new();
    let mut untracked_total = 0;
    for change in changes {
        let absolute = root.join(&change.path);
        if !absolute.starts_with(cwd) {
            continue;
        }
        let status = classify(change.index, change.worktree);
        if status == "untracked" {
            untracked_total += untracked_lines(&absolute);
        }
        let mut entry = json!({
            "filePath": absolute.display().to_string(),
            "status": status,
            "indexStatus": change.index.to_string(),
            "worktreeStatus": change.worktree.to_string(),
        });
        if let Some(original) = change.original {
            entry["originalPath"] = json!(root.join(original).display().to_string());
        }
        files.push(entry);
    }

    // The totals are the diff against `HEAD` within the project, plus the new
    // lines of untracked files (which have no `HEAD` to be compared with).
    let relative = cwd
        .strip_prefix(&root)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let pathspec = if relative.is_empty() {
        ".".to_string()
    } else {
        relative
    };
    let (additions, deletions) = run(
        &root,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--numstat",
            "HEAD",
            "--",
            &pathspec,
        ],
        MAX_OUTPUT,
    )
    .await
    .map(|bytes| sum_numstat(&String::from_utf8_lossy(&bytes)))
    .unwrap_or((0, 0));

    json!({
        "isGitRepository": true,
        "repositoryRoot": root.display().to_string(),
        "branch": branch_of(&root).await,
        "files": files,
        "additions": additions + untracked_total,
        "deletions": deletions,
    })
}

/// The patch `git diff` reports for one file.
///
/// A deleted file is compared with its old path as well, so a rename shows the
/// change of contents on both sides. An added file with nothing committed yet
/// falls back to a synthesized new-file patch, which is the only way an
/// untracked file can be shown at all: it has no history to diff against.
async fn diff_text(root: &Path, relative: &str, original: Option<&str>) -> Option<String> {
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--unified=3",
        "HEAD",
        "--",
    ];
    match original {
        Some(old) if old != relative => {
            args.push(old);
            args.push(relative);
        }
        _ => args.push(relative),
    }
    let out = run(root, &args, MAX_OUTPUT).await?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// The patch that would add a file whose content is `text`.
fn new_file_patch(relative: &str, text: &str) -> String {
    let ending = text.ends_with('\n');
    let lines: Vec<&str> = if ending {
        let mut parts: Vec<&str> = text.split('\n').collect();
        parts.pop();
        parts
    } else {
        text.split('\n').collect()
    };
    let body = lines
        .iter()
        .map(|line| format!("+{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let note = if ending || lines.is_empty() {
        String::new()
    } else {
        "\n\\ No newline at end of file".to_string()
    };
    format!(
        "diff --git a/{relative} b/{relative}\nnew file mode 100644\n--- /dev/null\n+++ b/{relative}\n@@ -0,0 +1,{} @@\n{body}{note}",
        lines.len()
    )
}

/// The diff answer for one resolved file.
async fn diff_of(cwd: &Path, path: &Path) -> Value {
    // The repository is found from the file's own folder, so a nested repository
    // answers about itself rather than about the outer one.
    let candidate = path.parent().unwrap_or(cwd);
    let root = match repository_root(candidate).await {
        Some(root) => root,
        None => match repository_root(cwd).await {
            Some(root) => root,
            None => return json!({ "supported": false }),
        },
    };
    let Ok(relative) = path.strip_prefix(&root) else {
        return json!({ "supported": false });
    };
    let relative = relative.to_string_lossy().replace('\\', "/");

    let changes = run(
        &root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        MAX_OUTPUT,
    )
    .await
    .map(|bytes| parse_status(&bytes))
    .unwrap_or_default();
    let Some(change) = changes.iter().find(|change| change.path == relative) else {
        // A file with nothing to report is a clean file: `supported: false` is
        // how pi-web's page reads "there is no diff to show".
        return json!({ "supported": false });
    };
    let status = classify(change.index, change.worktree);
    let original = change.original.as_deref();

    let patch = if status == "deleted" {
        diff_text(&root, &relative, original).await
    } else {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => return json!({ "supported": false }),
        };
        if !metadata.is_file() || metadata.len() > MAX_UNTRACKED_BYTES {
            return json!({ "supported": false });
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => return json!({ "supported": false }),
        };
        if bytes.contains(&0) {
            return json!({ "supported": false });
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if status == "untracked" {
            Some(new_file_patch(&relative, &text))
        } else {
            match diff_text(&root, &relative, original).await {
                Some(patch) => Some(patch),
                // An added file whose `HEAD` does not exist yet has no diff to
                // report; its content is the whole change.
                None if status == "added" => Some(new_file_patch(&relative, &text)),
                None => None,
            }
        }
    };

    match patch {
        Some(patch) if patch.contains("\n@@ ") => json!({
            "supported": true,
            "status": status,
            "patch": patch,
        }),
        _ => json!({ "supported": false }),
    }
}

/// What the repository looks like from one folder.
struct ProjectInfo {
    /// The main repository's folder, which is where worktrees are listed.
    root: PathBuf,
    /// `cwd` is the top of a working tree (not a subfolder of one).
    is_top_level: bool,
}

/// Resolve the repository a folder belongs to, and whether the folder is its top.
///
/// A linked worktree has a `.git` file naming the main repository's `worktrees/`
/// directory; its `--git-dir` differs from `--git-common-dir`, which is what
/// distinguishes it from the main checkout. The main repository's folder is then
/// the common directory with its trailing `.git` removed.
async fn project_info(cwd: &Path) -> Option<ProjectInfo> {
    let out = run(
        cwd,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
            "--git-dir",
            "--show-toplevel",
        ],
        8192,
    )
    .await?;
    let text = String::from_utf8_lossy(&out);
    let mut lines = text.lines();
    let common = PathBuf::from(lines.next()?.trim());
    let git_dir = PathBuf::from(lines.next()?.trim());
    let toplevel = PathBuf::from(lines.next()?.trim());
    let toplevel = std::fs::canonicalize(&toplevel).unwrap_or(toplevel);
    let common = std::fs::canonicalize(&common).unwrap_or(common);
    let git_dir = std::fs::canonicalize(&git_dir).unwrap_or(git_dir);

    let is_top_level = cwd == toplevel;
    let is_worktree = git_dir != common && is_top_level;
    let root = if is_worktree {
        // `.../repo/.git` → `.../repo`; a bare repository has no `.git` suffix,
        // in which case the common directory itself is the project.
        match (
            common.file_name().and_then(|name| name.to_str()),
            common.parent(),
        ) {
            (Some(".git"), Some(parent)) => parent.to_path_buf(),
            _ => common.clone(),
        }
    } else {
        toplevel
    };
    Some(ProjectInfo { root, is_top_level })
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch: Option<String>,
    /// The record said `prunable`: git knows the folder is gone.
    pub missing: bool,
}

impl WorktreeEntry {
    /// Whether the folder can be shown at all: git's own answer, plus the
    /// filesystem's, because a pruned folder is not always marked first.
    fn gone(&self) -> bool {
        self.missing || !Path::new(&self.path).exists()
    }
}

/// Parse `git worktree list --porcelain`.
///
/// Records are blank-line separated stanzas of `key value` lines. A stanza is
/// pushed when the next `worktree ` line starts, and at the end of the output,
/// which is why the flush happens in both places.
fn parse_worktrees(text: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    let mut flush = |current: &mut Option<WorktreeEntry>| {
        if let Some(entry) = current.take() {
            if !entry.path.is_empty() {
                entries.push(entry);
            }
        }
    };

    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            flush(&mut current);
            current = Some(WorktreeEntry {
                path: path.trim().to_string(),
                branch: None,
                missing: false,
            });
        } else if let Some(branch) = line.strip_prefix("branch ") {
            if let Some(entry) = current.as_mut() {
                entry.branch = Some(branch.trim().trim_start_matches("refs/heads/").to_string());
            }
        } else if line.starts_with("prunable") {
            if let Some(entry) = current.as_mut() {
                entry.missing = true;
            }
        } else if line.trim().is_empty() {
            flush(&mut current);
        }
    }
    flush(&mut current);
    entries
}

/// The worktrees answer for one project folder.
async fn worktrees_of(cwd: &Path) -> Value {
    let Some(info) = project_info(cwd).await else {
        // Not a repository: the page shows no worktree list, and says so by
        // `isGit: false` rather than by an error.
        return json!({
            "projectRoot": cwd.display().to_string(),
            "projectKey": cwd.display().to_string(),
            "isGit": false,
            "isTopLevel": false,
            "currentWorktreePath": null,
            "worktrees": [],
        });
    };

    // One listing answers both questions: that there is a worktree list at
    // all (`isGit`), and what it contains.
    let listed = run(&info.root, &["worktree", "list", "--porcelain"], MAX_OUTPUT)
        .await
        .map(|bytes| parse_worktrees(&String::from_utf8_lossy(&bytes)));
    let is_git = listed.is_some();
    let listed = listed.unwrap_or_default();

    // The main checkout is the first stanza. A worktree whose folder is gone
    // would be an entry the page cannot open, so it is left out.
    let mut worktrees = Vec::new();
    let mut current = None;
    for (index, entry) in listed.iter().filter(|entry| !entry.gone()).enumerate() {
        // Git reports the path it was given, which may be a link: comparing the
        // canonical forms is what makes the current worktree recognizable.
        let canonical =
            std::fs::canonicalize(&entry.path).unwrap_or_else(|_| PathBuf::from(&entry.path));
        if canonical == cwd {
            current = Some(entry.path.clone());
        }
        worktrees.push(json!({
            "path": entry.path,
            "branch": entry.branch,
            "isMain": index == 0,
        }));
    }

    json!({
        "projectRoot": info.root.display().to_string(),
        "projectKey": info.root.display().to_string(),
        "isGit": is_git,
        "isTopLevel": info.is_top_level,
        "currentWorktreePath": current,
        "worktrees": worktrees,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_record_is_read_as_its_two_columns() {
        let changes = parse_status(b"M  src/main.rs\0?? notes.txt\0");
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].path, "src/main.rs");
        assert_eq!((changes[0].index, changes[0].worktree), ('M', ' '));
        assert_eq!(changes[1].path, "notes.txt");
        assert_eq!(classify(changes[1].index, changes[1].worktree), "untracked");
    }

    #[test]
    fn a_rename_carries_the_original_path() {
        let changes = parse_status(b"R  new name.rs\0old name.rs\0");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "new name.rs");
        assert_eq!(changes[0].original.as_deref(), Some("old name.rs"));
        assert_eq!(classify(changes[0].index, changes[0].worktree), "renamed");
    }

    #[test]
    fn a_path_with_a_newline_survives_the_nul_separated_form() {
        let changes = parse_status(b"?? odd\nname.txt\0");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "odd\nname.txt");
    }

    #[test]
    fn the_status_of_a_change_names_the_right_letter() {
        assert_eq!(classify('M', ' '), "modified");
        assert_eq!(classify(' ', 'M'), "modified");
        assert_eq!(classify('A', ' '), "added");
        assert_eq!(classify('D', ' '), "deleted");
        assert_eq!(classify('U', 'U'), "conflict");
        assert_eq!(classify('D', 'D'), "conflict");
        assert_eq!(classify('D', 'U'), "conflict");
        assert_eq!(classify('A', 'A'), "conflict");
        assert_eq!(classify('R', ' '), "renamed");
        assert_eq!(classify('C', ' '), "renamed");
        assert_eq!(classify('?', '?'), "untracked");
        // An ignored record never reaches the panel, but it is not a conflict.
        assert_eq!(classify('!', '!'), "modified");
    }

    #[test]
    fn numstat_totals_ignore_binary_rows() {
        let (added, removed) = sum_numstat("12\t3\tsrc/main.rs\n-\t-\tlogo.png\n4\t0\tnew.rs\n");
        assert_eq!((added, removed), (16, 3));
    }

    #[test]
    fn a_new_file_patch_has_the_lines_and_the_headers() {
        let patch = new_file_patch("notes.txt", "one\ntwo\n");
        assert!(
            patch.starts_with("diff --git a/notes.txt b/notes.txt\n"),
            "{patch}"
        );
        assert!(patch.contains("--- /dev/null"));
        assert!(patch.contains("+++ b/notes.txt"));
        assert!(patch.contains("@@ -0,0 +1,2 @@\n+one\n+two"), "{patch}");
        assert!(!patch.contains("No newline"), "{patch}");
    }

    #[test]
    fn a_new_file_patch_notes_a_missing_final_newline() {
        let patch = new_file_patch("notes.txt", "one\ntwo");
        assert!(patch.contains("@@ -0,0 +1,2 @@"), "{patch}");
        assert!(patch.contains("\\ No newline at end of file"), "{patch}");
    }

    #[test]
    fn worktrees_are_read_from_the_porcelain_list() {
        let text = "worktree /repo\nHEAD abc\nbranch refs/heads/main\n\nworktree /repo-worktrees/feat\nHEAD def\nbranch refs/heads/feat\n\n";
        let entries = parse_worktrees(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "/repo");
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(!entries[0].missing);
        assert_eq!(entries[1].path, "/repo-worktrees/feat");
        assert_eq!(entries[1].branch.as_deref(), Some("feat"));
    }

    #[test]
    fn a_prunable_worktree_is_marked_missing() {
        let text = "worktree /repo\nbranch refs/heads/main\n\nworktree /gone\nbranch refs/heads/old\nprunable gitdir file points to non-existent location\n\n";
        let entries = parse_worktrees(text);
        assert!(!entries[0].missing);
        assert!(entries[1].missing, "a prunable record is missing");
    }

    #[test]
    fn a_detached_worktree_has_no_branch() {
        let text = "worktree /repo\nHEAD abc\ndetached\n\n";
        let entries = parse_worktrees(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].branch, None);
    }
}
