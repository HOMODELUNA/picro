//! The `read` tool (spec sections 8.2 and 8.6).
//!
//! Output is the file's text without line numbers, truncated to 2000 lines or
//! 50KB. Relative paths resolve against the session working directory, `~` is
//! supported, and absolute paths are allowed. Directories, missing files,
//! non-UTF-8 content, and images are `isError` results.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use super::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, truncate_head};
use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Description advertised for the `read` tool (spec section 8.2).
pub const READ_DESCRIPTION: &str = "Read the contents of a file. For text files, output is truncated to 2000 lines or 50KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.";

/// Short summary advertised in the system prompt's `<tools>` section.
pub const READ_SUMMARY: &str = "Read file contents";

/// Image extensions rejected by v1.
const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"];

/// The built-in `read` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadTool;

#[derive(Debug, Deserialize)]
struct ReadArguments {
    path: String,
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    limit: Option<u64>,
}

impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn summary(&self) -> &str {
        READ_SUMMARY
    }

    fn description(&self) -> &str {
        READ_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the file to read (relative or absolute)"
                },
                "offset": {
                    "type": "number",
                    "description": "Line number to start reading from (1-indexed)"
                },
                "limit": {
                    "type": "number",
                    "description": "Maximum number of lines to read"
                }
            },
            "required": ["path"]
        })
    }

    fn execute<'a>(&'a self, context: ToolContext, arguments: Value) -> ToolFuture<'a> {
        Box::pin(async move {
            let arguments: ReadArguments = match serde_json::from_value(arguments) {
                Ok(arguments) => arguments,
                Err(err) => {
                    return ToolOutput::error(format!("Invalid arguments for tool read: {err}"));
                }
            };

            match tokio::task::spawn_blocking(move || read_file(&context, arguments)).await {
                Ok(output) => output,
                Err(err) => ToolOutput::error(format!("read tool failed: {err}")),
            }
        })
    }
}

/// Read one file according to the spec's error and truncation rules.
fn read_file(context: &ToolContext, arguments: ReadArguments) -> ToolOutput {
    if arguments.path.is_empty() {
        return ToolOutput::error("Invalid arguments for tool read: path must not be empty");
    }

    let path = resolve_path(&context.cwd, &arguments.path);
    let display = path.display();

    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return ToolOutput::error(format!("File not found: {display}"));
        }
        Err(err) => return ToolOutput::error(format!("Cannot access {display}: {err}")),
    };

    if metadata.is_dir() {
        return ToolOutput::error(format!("Path is a directory, not a file: {display}"));
    }

    if is_image(&path) {
        return ToolOutput::error(format!(
            "Cannot read {display}: image input is not supported in this build; use bash to inspect binary files"
        ));
    }

    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => return ToolOutput::error(format!("Cannot read {display}: {err}")),
    };

    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return ToolOutput::error(format!(
                "Cannot read {display}: the file is not valid UTF-8; use bash to inspect binary files"
            ));
        }
    };

    render(&text, &path, arguments.offset, arguments.limit)
}

/// Apply offset/limit and truncation to the decoded file text.
fn render(text: &str, path: &Path, offset: Option<u64>, limit: Option<u64>) -> ToolOutput {
    let lines = split_lines(text);
    let total = lines.len();
    // An offset is only an error when the caller asked for one: reading an
    // empty file without `offset` succeeds with empty text (spec section 8.2).
    let explicit_offset = offset.is_some();
    let offset = offset.unwrap_or(1).max(1) as usize;

    if explicit_offset && offset > total {
        return ToolOutput::error(format!(
            "Offset {offset} is beyond end of file ({total} lines total)"
        ));
    }

    let start = offset - 1;
    let end = match limit {
        Some(limit) => start.saturating_add(limit as usize).min(total),
        None => total,
    };
    let selected = &lines[start..end];

    let truncated = truncate_head(selected, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);

    if truncated.first_line_exceeds_limit {
        return ToolOutput::success(format!(
            "[Line {offset} exceeds {DEFAULT_MAX_BYTES} bytes. Use bash: sed -n '{offset}p' {} | head -c {DEFAULT_MAX_BYTES}]",
            path.display()
        ));
    }

    let mut content = truncated.content;
    if truncated.line_count < selected.len() {
        let last = offset + truncated.line_count - 1;
        content.push_str(&format!(
            "\n\n[Showing lines {offset}-{last} of {total}. Use offset={} to continue.]",
            last + 1
        ));
    }

    ToolOutput::success(content)
}

/// Split text into lines, dropping the empty element after a trailing newline.
fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines = text.split('\n').collect::<Vec<_>>();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

/// Resolve a tool path against the session cwd, expanding a leading `~`.
fn resolve_path(cwd: &Path, path: &str) -> PathBuf {
    let expanded = expand_tilde(path);
    if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    }
}

/// Expand `~` and `~/...` to the user's home directory.
fn expand_tilde(path: &str) -> PathBuf {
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

/// Whether the extension marks the file as an image.
fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .is_some_and(|extension| IMAGE_EXTENSIONS.contains(&extension.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(dir: &tempfile::TempDir) -> ToolContext {
        ToolContext::new(dir.path())
    }

    fn read(dir: &tempfile::TempDir, path: &str) -> ToolOutput {
        read_file(
            &context(dir),
            ReadArguments {
                path: path.to_string(),
                offset: None,
                limit: None,
            },
        )
    }

    fn read_with(dir: &tempfile::TempDir, path: &str, offset: u64, limit: u64) -> ToolOutput {
        read_file(
            &context(dir),
            ReadArguments {
                path: path.to_string(),
                offset: Some(offset),
                limit: Some(limit),
            },
        )
    }

    #[test]
    fn reads_a_relative_path_without_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\nbeta\n").unwrap();

        let output = read(&dir, "notes.txt");
        assert!(!output.is_error);
        assert_eq!(output.content, "alpha\nbeta");
    }

    #[test]
    fn reads_an_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abs.txt");
        fs::write(&path, "absolute").unwrap();

        let output = read(&dir, path.to_str().unwrap());
        assert!(!output.is_error);
        assert_eq!(output.content, "absolute");
    }

    #[test]
    fn offset_and_limit_select_a_window() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lines.txt"), "one\ntwo\nthree\nfour\n").unwrap();

        let output = read_with(&dir, "lines.txt", 2, 2);
        assert!(!output.is_error);
        assert_eq!(output.content, "two\nthree");
    }

    #[test]
    fn offset_beyond_the_end_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lines.txt"), "one\ntwo\nthree\n").unwrap();

        let output = read_with(&dir, "lines.txt", 9, 1);
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Offset 9 is beyond end of file (3 lines total)"
        );
    }

    #[test]
    fn an_explicit_offset_on_an_empty_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("empty.txt"), "").unwrap();

        let output = read_with(&dir, "empty.txt", 1, 1);
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Offset 1 is beyond end of file (0 lines total)"
        );
    }

    #[test]
    fn an_empty_file_reads_as_empty_text() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("empty.txt"), "").unwrap();

        let output = read(&dir, "empty.txt");
        assert!(!output.is_error);
        assert_eq!(output.content, "");
    }

    #[test]
    fn directories_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("nested")).unwrap();

        let output = read(&dir, "nested");
        assert!(output.is_error);
        assert!(output.content.contains("directory"));
    }

    #[test]
    fn missing_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let output = read(&dir, "missing.txt");
        assert!(output.is_error);
        assert!(output.content.contains("File not found"));
    }

    #[test]
    fn binary_files_are_rejected_with_a_bash_hint() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("blob.bin"), [0xff, 0xfe, 0x00, 0x01]).unwrap();

        let output = read(&dir, "blob.bin");
        assert!(output.is_error);
        assert!(output.content.contains("not valid UTF-8"));
        assert!(output.content.contains("bash"));
    }

    #[test]
    fn images_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("photo.PNG"), [0x89, 0x50, 0x4e, 0x47]).unwrap();

        let output = read(&dir, "photo.PNG");
        assert!(output.is_error);
        assert!(output.content.contains("image input is not supported"));
    }

    #[test]
    fn output_is_truncated_at_two_thousand_lines_with_a_continue_hint() {
        let dir = tempfile::tempdir().unwrap();
        let text = (1..=2500)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(dir.path().join("big.txt"), text).unwrap();

        let output = read(&dir, "big.txt");
        assert!(!output.is_error);
        assert!(
            output
                .content
                .ends_with("[Showing lines 1-2000 of 2500. Use offset=2001 to continue.]")
        );
        assert!(output.content.starts_with("line 1\nline 2\n"));
        assert!(!output.content.contains("line 2001\nline 2002"));
    }

    #[test]
    fn output_is_truncated_at_fifty_kilobytes() {
        let dir = tempfile::tempdir().unwrap();
        // 100 lines of 1KB each = 100KB, so the byte limit wins before line 100.
        let line = "x".repeat(1024);
        let text = (0..100)
            .map(|_| line.clone())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(dir.path().join("bytes.txt"), text).unwrap();

        let output = read(&dir, "bytes.txt");
        assert!(!output.is_error);
        assert!(output.content.len() < DEFAULT_MAX_BYTES + 200);
        assert!(output.content.contains("[Showing lines 1-"));
        assert!(output.content.contains("of 100. Use offset="));
    }

    #[test]
    fn a_first_line_over_the_byte_limit_suggests_sed() {
        let dir = tempfile::tempdir().unwrap();
        let line = "y".repeat(DEFAULT_MAX_BYTES + 1);
        fs::write(dir.path().join("long.txt"), format!("{line}\nshort\n")).unwrap();

        let output = read(&dir, "long.txt");
        assert!(!output.is_error);
        assert!(output.content.contains("Use bash: sed -n '1p'"));
        assert!(output.content.contains("head -c 51200"));
    }

    #[test]
    fn a_large_offset_still_reports_the_absolute_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let text = (1..=4500)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(dir.path().join("big.txt"), text).unwrap();

        let output = read_with(&dir, "big.txt", 1001, 5000);
        assert!(!output.is_error);
        assert!(output.content.starts_with("line 1001\nline 1002\n"));
        assert!(
            output
                .content
                .ends_with("[Showing lines 1001-3000 of 4500. Use offset=3001 to continue.]")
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

    #[tokio::test]
    async fn invalid_arguments_become_an_error_result() {
        let dir = tempfile::tempdir().unwrap();
        let output = ReadTool.execute(context(&dir), json!({ "path": 7 })).await;
        assert!(output.is_error);
        assert!(output.content.contains("Invalid arguments for tool read"));
    }

    #[tokio::test]
    async fn missing_path_becomes_an_error_result() {
        let dir = tempfile::tempdir().unwrap();
        let output = ReadTool.execute(context(&dir), json!({})).await;
        assert!(output.is_error);
        assert!(output.content.contains("Invalid arguments"));
    }
}
