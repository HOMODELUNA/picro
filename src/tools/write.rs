//! The `write` tool (spec section 8.5).
//!
//! The model creates a file or replaces its whole content; missing parent
//! directories are created first. Relative paths resolve against the session
//! working directory, `~` is supported, and absolute paths are allowed.
//!
//! Like `edit`, the mutation runs on a blocking thread, replaces the file
//! atomically through a temporary sibling and a rename, and holds the shared
//! per-path lock so a `write` and an `edit` of the same file cannot interleave.
//! Overwriting keeps the original permission bits; a new file gets the mode a
//! plain `create` would produce. A symlink is followed, so the link target is
//! rewritten and the link itself survives. The success message is exactly
//! `Successfully wrote to <path>` with the path string the caller passed.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use super::atomic::{default_permissions, preserved_permissions, write_atomically};
use super::lock::with_file_lock;
use super::path::resolve_path;
use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Description advertised for the `write` tool (spec section 8.5).
pub const WRITE_DESCRIPTION: &str = "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.";

/// Short summary advertised in the system prompt's `<tools>` section.
pub const WRITE_SUMMARY: &str = "Create or overwrite files";

/// Longest chain of symlinks followed before giving up, matching common
/// platform limits closely enough to break cycles.
const MAX_SYMLINK_HOPS: usize = 32;

/// The built-in `write` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct WriteTool;

#[derive(Debug, Deserialize)]
struct WriteArguments {
    path: String,
    content: String,
}

/// The declared `write` argument schema (spec section 8.5).
pub fn write_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to the file to write (relative or absolute)"
            },
            "content": {
                "type": "string",
                "description": "Content to write to the file"
            }
        },
        "required": ["path", "content"]
    })
}

impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn summary(&self) -> &str {
        WRITE_SUMMARY
    }

    fn description(&self) -> &str {
        WRITE_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        write_parameters()
    }

    fn execute<'a>(&'a self, context: ToolContext, arguments: Value) -> ToolFuture<'a> {
        Box::pin(async move {
            let arguments: WriteArguments = match serde_json::from_value(arguments) {
                Ok(arguments) => arguments,
                Err(err) => {
                    return ToolOutput::error(format!("Invalid arguments for tool write: {err}"));
                }
            };

            if arguments.path.is_empty() {
                return ToolOutput::error(
                    "Invalid arguments for tool write: path must not be empty",
                );
            }

            // The lock, the directory creation, and the rename all happen on a
            // blocking thread; the async runtime never waits on a
            // `std::sync::Mutex`.
            match tokio::task::spawn_blocking(move || run_write(&context, arguments)).await {
                Ok(output) => output,
                Err(err) => ToolOutput::error(format!("write tool failed: {err}")),
            }
        })
    }
}

/// Resolve the path and write the file under the per-path lock.
fn run_write(context: &ToolContext, arguments: WriteArguments) -> ToolOutput {
    let WriteArguments {
        path: raw_path,
        content,
    } = arguments;
    let path = resolve_path(&context.cwd, &raw_path);
    let target = resolve_target(&path);
    with_file_lock(&target, || write_file(&target, &raw_path, &content))
}

/// Follow symlinks so the link target is rewritten instead of the link being
/// replaced by a regular file. Canonicalizing an existing target also makes the
/// lock key match every other spelling of the same file; a dangling link is
/// resolved by hand so writing through it still creates its target.
fn resolve_target(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }

    let mut target = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_symlink() => match fs::read_link(&target) {
                Ok(link) if link.is_absolute() => target = link,
                Ok(link) => {
                    let parent = target.parent().unwrap_or_else(|| Path::new("."));
                    target = parent.join(link);
                }
                Err(_) => break,
            },
            _ => break,
        }
    }
    target
}

/// Create the parent directories and atomically replace the file.
///
/// `display_path` is the string the caller passed, so results and errors talk
/// about the same path the model used.
fn write_file(path: &Path, display_path: &str, content: &str) -> ToolOutput {
    let existing = match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            return ToolOutput::error(format!(
                "Could not write file: {display_path}. Path is a directory, not a file."
            ));
        }
        Ok(metadata) => Some(metadata),
        // `NotADirectory` means an ancestor is a file; `create_dir_all` then
        // reports it as a parent-creation failure with a clearer message.
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => None,
        Err(err) => return ToolOutput::error(format!("Could not access {display_path}: {err}")),
    };

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if let Err(err) = fs::create_dir_all(parent) {
            return ToolOutput::error(format!(
                "Could not create parent directories for {display_path}: {err}"
            ));
        }
    }

    let permissions = match &existing {
        Some(metadata) => Some(preserved_permissions(metadata)),
        None => default_permissions(),
    };

    if let Err(err) = write_atomically(path, content, permissions) {
        return ToolOutput::error(format!("Could not write {display_path}: {err}"));
    }

    ToolOutput::success(format!("Successfully wrote to {display_path}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::edit::EditTool;

    fn context(dir: &tempfile::TempDir) -> ToolContext {
        ToolContext::new(dir.path())
    }

    async fn write(dir: &tempfile::TempDir, path: &str, content: &str) -> ToolOutput {
        WriteTool
            .execute(context(dir), json!({ "path": path, "content": content }))
            .await
    }

    fn read(dir: &tempfile::TempDir, path: &str) -> String {
        fs::read_to_string(dir.path().join(path)).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_missing_file_is_created_with_the_given_content() {
        let dir = tempfile::tempdir().unwrap();

        let output = write(&dir, "notes.txt", "alpha\nbeta\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "alpha\nbeta\n");
        assert_eq!(
            names(dir.path()),
            ["notes.txt"],
            "only the target file is left behind"
        );
    }

    #[tokio::test]
    async fn the_success_message_is_exactly_the_written_path() {
        let dir = tempfile::tempdir().unwrap();

        let output = write(&dir, "notes.txt", "alpha\n").await;
        assert_eq!(output.content, "Successfully wrote to notes.txt");
        assert!(!output.is_error);
        assert!(output.details.is_none());
    }

    #[tokio::test]
    async fn an_existing_file_is_overwritten_completely() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("notes.txt"),
            "long original content\nsecond line\n",
        )
        .unwrap();

        let output = write(&dir, "notes.txt", "short\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "short\n");
    }

    #[tokio::test]
    async fn empty_content_truncates_the_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();

        let output = write(&dir, "notes.txt", "").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "");
    }

    #[tokio::test]
    async fn missing_parent_directories_are_created_recursively() {
        let dir = tempfile::tempdir().unwrap();

        let output = write(&dir, "one/two/three/notes.txt", "alpha\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "one/two/three/notes.txt"), "alpha\n");
        assert!(dir.path().join("one/two/three").is_dir());
    }

    #[tokio::test]
    async fn a_lone_file_name_needs_no_parent_creation() {
        let dir = tempfile::tempdir().unwrap();

        let output = write(&dir, "notes.txt", "alpha\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "alpha\n");
    }

    #[tokio::test]
    async fn relative_paths_resolve_against_the_session_cwd_and_absolute_paths_work() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();

        // A relative path lands in the session cwd, not the process cwd.
        let relative = write(&dir, "sub/notes.txt", "relative\n").await;
        assert!(!relative.is_error, "{}", relative.content);
        assert_eq!(read(&dir, "sub/notes.txt"), "relative\n");

        let absolute_path = other.path().join("absolute.txt");
        let absolute = write(&dir, absolute_path.to_str().unwrap(), "absolute\n").await;
        assert!(!absolute.is_error, "{}", absolute.content);
        assert_eq!(
            absolute.content,
            format!("Successfully wrote to {}", absolute_path.display())
        );
        assert_eq!(fs::read_to_string(&absolute_path).unwrap(), "absolute\n");
        assert!(!dir.path().join("absolute.txt").exists());
    }

    #[tokio::test]
    async fn a_tilde_path_expands_to_the_home_directory() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let name = format!(".picro-write-test-{}.txt", uuid::Uuid::new_v4());
        let path = home.join(&name);
        let dir = tempfile::tempdir().unwrap();

        let output = write(&dir, &format!("~/{name}"), "home\n").await;
        let stored = fs::read_to_string(&path);
        let _ = fs::remove_file(&path);

        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, format!("Successfully wrote to ~/{name}"));
        assert_eq!(stored.unwrap(), "home\n");
    }

    #[tokio::test]
    async fn a_dotted_spelling_writes_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();

        let output = write(&dir, "./sub/../notes.txt", "alpha\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "alpha\n");
    }

    #[tokio::test]
    async fn a_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("nested")).unwrap();

        let output = write(&dir, "nested", "alpha\n").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Could not write file: nested. Path is a directory, not a file."
        );
        assert!(dir.path().join("nested").is_dir());
    }

    #[tokio::test]
    async fn a_parent_that_is_a_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("blocker"), "not a directory").unwrap();

        let output = write(&dir, "blocker/notes.txt", "alpha\n").await;
        assert!(output.is_error);
        assert!(
            output
                .content
                .starts_with("Could not create parent directories for blocker/notes.txt"),
            "{}",
            output.content
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("blocker")).unwrap(),
            "not a directory"
        );
    }

    #[tokio::test]
    async fn an_empty_path_is_an_argument_error() {
        let dir = tempfile::tempdir().unwrap();

        let output = write(&dir, "", "alpha\n").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Invalid arguments for tool write: path must not be empty"
        );
        assert_eq!(names(dir.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn malformed_arguments_are_argument_errors() {
        let dir = tempfile::tempdir().unwrap();

        let missing_content = WriteTool
            .execute(context(&dir), json!({ "path": "notes.txt" }))
            .await;
        assert!(missing_content.is_error);
        assert!(
            missing_content
                .content
                .contains("Invalid arguments for tool write"),
            "{}",
            missing_content.content
        );

        let missing_path = WriteTool
            .execute(context(&dir), json!({ "content": "alpha\n" }))
            .await;
        assert!(missing_path.is_error);
        assert!(
            missing_path
                .content
                .contains("Invalid arguments for tool write")
        );

        let wrong_type = WriteTool
            .execute(context(&dir), json!({ "path": "notes.txt", "content": 42 }))
            .await;
        assert!(wrong_type.is_error);
        assert!(
            wrong_type
                .content
                .contains("Invalid arguments for tool write")
        );

        let not_an_object = WriteTool.execute(context(&dir), json!("nope")).await;
        assert!(not_an_object.is_error);
        assert!(
            not_an_object
                .content
                .contains("Invalid arguments for tool write")
        );

        assert_eq!(
            names(dir.path()),
            Vec::<String>::new(),
            "no rejected call creates a file"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_original_mode_is_preserved_on_overwrite() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        for mode in [0o600, 0o640, 0o755] {
            let name = format!("mode-{mode:o}.sh");
            let path = dir.path().join(&name);
            fs::write(&path, "old\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

            let output = write(&dir, &name, "#!/bin/sh\necho new\n").await;
            assert!(!output.is_error, "{}", output.content);

            let stored = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(stored & 0o777, mode, "mode after write");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_file_is_readable_and_writable_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let output = write(&dir, "notes.txt", "alpha\n").await;
        assert!(!output.is_error, "{}", output.content);

        let mode = fs::metadata(dir.path().join("notes.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode & 0o600, 0o600, "owner can read and write");
        assert_eq!(mode & 0o111, 0, "a data file is not executable");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_write_leaves_the_original_intact() {
        use std::os::unix::fs::PermissionsExt;

        if unsafe { libc::geteuid() } == 0 {
            // root ignores directory permissions.
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("locked.txt");
        fs::write(&target, "alpha\n").unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();

        let output = write(&dir, "locked.txt", "replacement\n").await;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

        assert!(output.is_error);
        assert!(
            output.content.starts_with("Could not write locked.txt"),
            "{}",
            output.content
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "alpha\n");
        assert_eq!(names(dir.path()), ["locked.txt"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn writing_through_a_symlink_updates_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, "alpha\n").unwrap();
        std::os::unix::fs::symlink("target.txt", &link).unwrap();

        let output = write(&dir, "link.txt", "beta\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "Successfully wrote to link.txt");
        assert!(
            fs::symlink_metadata(&link).unwrap().is_symlink(),
            "the symlink must survive the write"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "beta\n");
        assert_eq!(fs::read_to_string(&link).unwrap(), "beta\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn writing_through_a_dangling_symlink_creates_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink("created.txt", &link).unwrap();

        let output = write(&dir, "link.txt", "beta\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert!(
            fs::symlink_metadata(&link).unwrap().is_symlink(),
            "the symlink must not be replaced"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("created.txt")).unwrap(),
            "beta\n"
        );
    }

    #[tokio::test]
    async fn concurrent_writes_leave_one_complete_content() {
        let dir = tempfile::tempdir().unwrap();
        let payloads = (0..8)
            .map(|index| format!("payload {index}\n").repeat(500))
            .collect::<Vec<_>>();

        let mut tasks = Vec::new();
        for payload in &payloads {
            let payload = payload.clone();
            let cwd = dir.path().to_path_buf();
            tasks.push(tokio::spawn(async move {
                WriteTool
                    .execute(
                        ToolContext::new(cwd),
                        json!({ "path": "hot.txt", "content": payload }),
                    )
                    .await
            }));
        }
        for task in tasks {
            let output = task.await.unwrap();
            assert!(!output.is_error, "{}", output.content);
        }

        let stored = read(&dir, "hot.txt");
        assert!(
            payloads.contains(&stored),
            "the file holds exactly one complete payload, not a mix"
        );
    }

    #[tokio::test]
    async fn a_write_and_an_edit_of_one_path_stay_whole() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("shared.txt"), "alpha\nbeta\n").unwrap();

        let (write_output, edit_output) = tokio::join!(
            write(&dir, "shared.txt", "gamma\n"),
            EditTool.execute(
                context(&dir),
                json!({
                    "path": "shared.txt",
                    "edits": [{ "oldText": "beta", "newText": "BETA" }],
                }),
            ),
        );

        assert!(!write_output.is_error, "{}", write_output.content);
        // Either the edit applied first and the write replaced its result, or
        // the write landed first and the edit found no `beta` left. Both orders
        // end with the complete written content.
        assert_eq!(read(&dir, "shared.txt"), "gamma\n");
        if !edit_output.is_error {
            assert_eq!(
                edit_output.content,
                "Successfully replaced 1 block(s) in shared.txt."
            );
        }
    }

    /// Run one `write` while another mutation holds the lock for `locked`.
    ///
    /// The holder is a real thread waiting on the shared per-path mutex, so the
    /// write provably cannot finish before the lock is released; the test
    /// returns the write's result.
    async fn write_while_locked(
        dir: &tempfile::TempDir,
        locked: &Path,
        path: &str,
        content: &str,
    ) -> ToolOutput {
        // Hold the shared path lock from a blocking thread, exactly as a slow
        // `edit` does while it reads and rewrites the file.
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let held_path = locked.to_path_buf();
        let holder = std::thread::spawn(move || {
            with_file_lock(&held_path, || {
                held_tx.send(()).expect("the test still waits");
                release_rx.recv().expect("the test releases the lock");
            });
        });
        held_rx.recv().expect("the lock is held");

        let cwd = dir.path().to_path_buf();
        let arguments = json!({ "path": path, "content": content });
        let mut write_task =
            tokio::spawn(async move { WriteTool.execute(ToolContext::new(cwd), arguments).await });

        // The write cannot finish (or touch the file) while the lock is held.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(250), &mut write_task)
                .await
                .is_err(),
            "write must block on the shared per-path lock"
        );

        release_tx.send(()).unwrap();
        holder.join().unwrap();
        write_task.await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_write_waits_for_the_lock_of_another_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.txt");
        fs::write(&path, "alpha\n").unwrap();

        let output = write_while_locked(&dir, &path, "shared.txt", "beta\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "Successfully wrote to shared.txt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "beta\n");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_spelling_of_a_path_shares_one_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.txt");
        fs::write(&path, "alpha\n").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();

        let dotted = write_while_locked(&dir, &path, "./shared.txt", "beta\n").await;
        assert!(!dotted.is_error, "{}", dotted.content);
        assert_eq!(fs::read_to_string(&path).unwrap(), "beta\n");

        let parented = write_while_locked(&dir, &path, "sub/../shared.txt", "gamma\n").await;
        assert!(!parented.is_error, "{}", parented.content);
        assert_eq!(fs::read_to_string(&path).unwrap(), "gamma\n");

        // An absolute spelling shares the lock too.
        let absolute = write_while_locked(&dir, &path, path.to_str().unwrap(), "delta\n").await;
        assert!(!absolute.is_error, "{}", absolute.content);
        assert_eq!(fs::read_to_string(&path).unwrap(), "delta\n");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writing_through_a_symlink_takes_the_lock_of_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, "alpha\n").unwrap();
        std::os::unix::fs::symlink("target.txt", &link).unwrap();

        // The lock is keyed by the link's target, so a write through the link
        // waits for a mutation of the target.
        let output = write_while_locked(&dir, &target, "link.txt", "beta\n").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "Successfully wrote to link.txt");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "beta\n");
    }

    #[test]
    fn the_schema_matches_the_spec() {
        let schema = write_parameters();
        assert_eq!(schema["type"], json!("object"));
        assert_eq!(schema["required"], json!(["path", "content"]));
        assert_eq!(
            schema["properties"]["path"]["description"],
            json!("Path to the file to write (relative or absolute)")
        );
        assert_eq!(
            schema["properties"]["content"]["description"],
            json!("Content to write to the file")
        );
    }
}
