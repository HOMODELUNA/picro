//! The `edit` tool (spec section 8.4).
//!
//! Every `edits[].oldText` is matched against the *original* file, never
//! against the result of an earlier edit in the same call. Matching happens on
//! LF-normalized text so a CRLF file can be edited with LF `oldText`, while the
//! bytes the edit does not touch keep their own line endings (CRLF, LF, or lone
//! CR) and a leading BOM is preserved. Writes go through a temporary file in
//! the target directory followed by a rename, so an interrupted edit never
//! leaves a truncated file behind; the original mode is copied onto the
//! replacement. A symlinked path is resolved first, so the real target is
//! rewritten and the symlink stays a symlink. Mutations of one path are
//! serialized by [`with_file_lock`]. The success message carries no diff, but
//! the structured `details` do (`diff`, `patch`, `firstChangedLine`) for the
//! UI.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};
use similar::{DiffOp, TextDiff};

use super::lock::with_file_lock;
use super::path::resolve_path;
use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Description advertised for the `edit` tool (spec section 8.4).
pub const EDIT_DESCRIPTION: &str = "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.";

/// Short summary advertised in the system prompt's `<tools>` section.
pub const EDIT_SUMMARY: &str = "Make precise file edits with exact text replacement, including multiple disjoint edits in one call";

/// The built-in `edit` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct EditTool;

/// Context lines kept around each change in the `diff` and `patch` details.
const CONTEXT_LINES: usize = 4;

#[derive(Debug, Deserialize)]
struct EditArguments {
    path: String,
    edits: Vec<ReplaceEdit>,
}

#[derive(Debug, Deserialize)]
struct ReplaceEdit {
    #[serde(rename = "oldText")]
    old_text: String,
    #[serde(rename = "newText")]
    new_text: String,
}

/// The declared `edit` argument schema (spec section 8.4).
pub fn edit_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to the file to edit (relative or absolute)"
            },
            "edits": {
                "type": "array",
                "description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
                "items": {
                    "type": "object",
                    "properties": {
                        "oldText": {
                            "type": "string",
                            "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call."
                        },
                        "newText": {
                            "type": "string",
                            "description": "Replacement text for this targeted edit."
                        }
                    },
                    "required": ["oldText", "newText"]
                }
            }
        },
        "required": ["path", "edits"]
    })
}

impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn summary(&self) -> &str {
        EDIT_SUMMARY
    }

    fn description(&self) -> &str {
        EDIT_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        edit_parameters()
    }

    fn execute<'a>(&'a self, context: ToolContext, arguments: Value) -> ToolFuture<'a> {
        Box::pin(async move {
            let arguments: EditArguments = match serde_json::from_value(arguments) {
                Ok(arguments) => arguments,
                Err(err) => {
                    return ToolOutput::error(format!("Invalid arguments for tool edit: {err}"));
                }
            };

            if arguments.path.is_empty() {
                return ToolOutput::error(
                    "Invalid arguments for tool edit: path must not be empty",
                );
            }

            if arguments.edits.is_empty() {
                return ToolOutput::error(
                    "Invalid arguments for tool edit: edits must contain at least one replacement",
                );
            }

            // The lock, the read, and the rename all happen on a blocking
            // thread; the async runtime never waits on a `std::sync::Mutex`.
            match tokio::task::spawn_blocking(move || run_edit(&context, arguments)).await {
                Ok(output) => output,
                Err(err) => ToolOutput::error(format!("edit tool failed: {err}")),
            }
        })
    }
}

/// Resolve the path and run the mutation under the per-file lock.
fn run_edit(context: &ToolContext, arguments: EditArguments) -> ToolOutput {
    let EditArguments {
        path: raw_path,
        edits,
    } = arguments;
    let path = resolve_path(&context.cwd, &raw_path);
    // Edit the symlink target, not the link: renaming the temporary file onto
    // the link itself would replace the link with a regular file. Canonicalize
    // also makes the lock key match every other spelling of the same file.
    let target = fs::canonicalize(&path).unwrap_or(path);
    with_file_lock(&target, || edit_file(&target, &raw_path, &edits))
}

/// Read, apply, and atomically rewrite one file.
///
/// `display_path` is the string the caller passed, so results and errors talk
/// about the same path the model used.
fn edit_file(path: &Path, display_path: &str, edits: &[ReplaceEdit]) -> ToolOutput {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return ToolOutput::error(format!(
                "Could not edit file: {display_path}. File not found."
            ));
        }
        Err(err) => {
            return ToolOutput::error(format!("Could not access {display_path}: {err}"));
        }
    };

    if metadata.is_dir() {
        return ToolOutput::error(format!(
            "Could not edit file: {display_path}. Path is a directory, not a file."
        ));
    }

    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => return ToolOutput::error(format!("Could not read {display_path}: {err}")),
    };

    let raw = match String::from_utf8(bytes) {
        Ok(raw) => raw,
        Err(_) => {
            return ToolOutput::error(format!(
                "Could not edit file: {display_path}. The file is not valid UTF-8; use bash to edit binary files."
            ));
        }
    };

    let (bom, text) = strip_bom(&raw);
    let base = normalize_to_lf(text);
    let applied = match apply_edits(&base, edits, display_path) {
        Ok(applied) => applied,
        Err(message) => return ToolOutput::error(message),
    };

    if base == applied.new_content {
        return ToolOutput::error(no_change_message(display_path, edits.len()));
    }

    // The diff describes `base` -> `new_content` (both LF); the file itself
    // keeps every byte the replacements do not cover.
    let written = if text == base {
        applied.new_content.clone()
    } else {
        apply_replacements_to_original(text, &applied.replacements)
    };
    let final_content = format!("{bom}{written}");
    let permissions = preserved_permissions(&metadata);
    if let Err(err) = write_atomically(path, &final_content, permissions) {
        return ToolOutput::error(format!("Could not write {display_path}: {err}"));
    }

    let (diff, first_changed_line) = generate_diff_string(&base, &applied.new_content);
    let patch = generate_unified_patch(display_path, &base, &applied.new_content);
    let details = json!({
        "diff": diff,
        "patch": patch,
        "firstChangedLine": first_changed_line,
    });

    ToolOutput::success(format!(
        "Successfully replaced {} block(s) in {display_path}.",
        edits.len()
    ))
    .with_details(details)
}

/// One `edits[]` entry matched against the original content.
struct MatchedEdit {
    /// Position of this edit in the caller's `edits` array.
    index: usize,
    /// Byte range of the match in the LF-normalized original content.
    start: usize,
    end: usize,
    new_text: String,
}

/// All edits applied to the LF-normalized original content.
struct AppliedEdits {
    /// Sorted, non-overlapping replacements in normalized byte offsets.
    replacements: Vec<MatchedEdit>,
    /// The normalized content with all replacements applied.
    new_content: String,
}

/// Match every edit against `base`; the result also carries the normalized
/// content with the replacements applied.
fn apply_edits(base: &str, edits: &[ReplaceEdit], path: &str) -> Result<AppliedEdits, String> {
    let mut matched = Vec::with_capacity(edits.len());

    for (index, edit) in edits.iter().enumerate() {
        let old_text = normalize_to_lf(&edit.old_text);
        let new_text = normalize_to_lf(&edit.new_text);

        if old_text.is_empty() {
            return Err(format!(
                "edits[{index}].oldText must not be empty in {path}."
            ));
        }

        // Every occurrence, including overlapping ones: `aa` occurs twice in
        // `aaa`, so accepting it would edit an ambiguous region.
        let count = count_occurrences(base, &old_text);
        match count {
            0 => {
                return Err(format!(
                    "Found 0 occurrences of edits[{index}] in {path}. The oldText must match exactly including all whitespace and newlines."
                ));
            }
            1 => {}
            count => {
                return Err(format!(
                    "Found {count} occurrences of edits[{index}] in {path}. Each oldText must be unique. Please provide more context to make it unique."
                ));
            }
        }

        let start = base
            .find(old_text.as_str())
            .expect("a single occurrence has a match");
        matched.push(MatchedEdit {
            index,
            start,
            end: start + old_text.len(),
            new_text,
        });
    }

    matched.sort_by_key(|edit| edit.start);
    for pair in matched.windows(2) {
        let (previous, current) = (&pair[0], &pair[1]);
        if previous.end > current.start {
            return Err(format!(
                "edits[{}] and edits[{}] overlap in {path}. Merge them into one edit or target disjoint regions.",
                previous.index, current.index
            ));
        }
    }

    let mut result = base.to_string();
    for edit in matched.iter().rev() {
        result.replace_range(edit.start..edit.end, &edit.new_text);
    }

    Ok(AppliedEdits {
        replacements: matched,
        new_content: result,
    })
}

/// Count every occurrence of `needle` in `haystack`, including overlapping
/// ones, by testing each character boundary.
fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(haystack.len()))
        .filter(|&index| haystack[index..].starts_with(needle))
        .count()
}

/// Normalize CRLF and lone CR to LF for matching.
fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Apply replacements matched in `normalize_to_lf(original)` to `original`
/// itself, so text outside the replaced ranges keeps its exact bytes, line
/// endings included.
///
/// Line breaks inside `newText` get the line ending of the line where the
/// replacement starts; normalization of the result equals the replacements
/// applied to the normalized content.
fn apply_replacements_to_original(original: &str, replacements: &[MatchedEdit]) -> String {
    // Only CRLF changes length when normalizing: the LF of the n-th CRLF (at
    // original offset p) sits at p - n in the normalized text. Adding the
    // number of CRLFs before a normalized offset gives the original offset.
    let mut crlf_before = 0usize;
    let mut next_crlf = original.find("\r\n");
    let mut to_original = |offset: usize| -> usize {
        while let Some(crlf) = next_crlf {
            if crlf - crlf_before >= offset {
                break;
            }
            crlf_before += 1;
            next_crlf = original[crlf + 2..]
                .find("\r\n")
                .map(|found| crlf + 2 + found);
        }
        offset + crlf_before
    };

    let mut result = String::with_capacity(original.len());
    let mut ends_with_cr = false;
    let mut push = |part: &str| {
        if part.is_empty() {
            return;
        }
        // A CR before a seam and an LF after it would merge into one CRLF line
        // break (a kept lone CR followed by inserted text starting with LF, or
        // both sides of a deleted range). Adding an LF keeps the CR its own
        // line break, so the written file shows the line breaks the diff shows.
        if ends_with_cr && part.starts_with('\n') {
            result.push('\n');
        }
        result.push_str(part);
        ends_with_cr = part.ends_with('\r');
    };

    let mut position = 0;
    for replacement in replacements {
        let start = to_original(replacement.start);
        push(&original[position..start]);
        let ending = get_line_ending_at(original, start);
        let new_text = if ending == "\n" {
            replacement.new_text.clone()
        } else {
            replacement.new_text.replace('\n', ending)
        };
        push(&new_text);
        position = to_original(replacement.end);
    }
    push(&original[position..]);

    result
}

/// Line ending of the line containing `offset`: its own LF or CRLF, or that of
/// the line before for an unterminated last line. A lone CR only counts in
/// files without any LF (classic Mac line endings); elsewhere it is more likely
/// a control character inside a line.
fn get_line_ending_at(content: &str, offset: usize) -> &'static str {
    let line_feed = content[offset..]
        .find('\n')
        .map(|found| offset + found)
        .or_else(|| content[..offset].rfind('\n'));
    match line_feed {
        None if content.contains('\r') => "\r",
        None => "\n",
        Some(index) if content[..index].ends_with('\r') => "\r\n",
        Some(_) => "\n",
    }
}

/// Split off a leading UTF-8 BOM so it is never part of a match.
fn strip_bom(content: &str) -> (&str, &str) {
    match content.strip_prefix('\u{FEFF}') {
        Some(rest) => ("\u{FEFF}", rest),
        None => ("", content),
    }
}

/// Replace the file atomically: write a temporary sibling, then rename it.
fn write_atomically(
    path: &Path,
    content: &str,
    permissions: fs::Permissions,
) -> std::io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(content.as_bytes())?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    fs::set_permissions(temp.path(), permissions)?;

    // A failed rename drops the temporary file (and only that), so the original
    // stays intact.
    temp.persist(path).map(|_| ()).map_err(|err| err.error)
}

/// Copy the original permission bits onto the replacement file (Unix keeps the
/// `0o777` and setuid/setgid/sticky bits).
#[cfg(unix)]
fn preserved_permissions(metadata: &fs::Metadata) -> fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    fs::Permissions::from_mode(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn preserved_permissions(metadata: &fs::Metadata) -> fs::Permissions {
    metadata.permissions()
}

/// A display-oriented diff with line numbers, plus the first changed line in
/// the new file (1-indexed).
fn generate_diff_string(old_content: &str, new_content: &str) -> (String, usize) {
    let diff = TextDiff::from_lines(old_content, new_content);
    let old_lines = diff.old_slices();
    let new_lines = diff.new_slices();
    let width = old_lines.len().max(new_lines.len()).to_string().len();

    let mut output = Vec::new();
    let mut first_changed_line = 0;

    for group in diff.grouped_ops(CONTEXT_LINES) {
        for op in group {
            match op {
                DiffOp::Equal { old_index, len, .. } => {
                    for offset in 0..len {
                        output.push(format!(
                            " {} {}",
                            padded(old_index + offset + 1, width),
                            line_text(old_lines[old_index + offset]),
                        ));
                    }
                }
                DiffOp::Delete {
                    old_index,
                    old_len,
                    new_index,
                } => {
                    if first_changed_line == 0 {
                        first_changed_line = new_index + 1;
                    }
                    for offset in 0..old_len {
                        output.push(format!(
                            "-{} {}",
                            padded(old_index + offset + 1, width),
                            line_text(old_lines[old_index + offset]),
                        ));
                    }
                }
                DiffOp::Insert {
                    new_index, new_len, ..
                } => {
                    if first_changed_line == 0 {
                        first_changed_line = new_index + 1;
                    }
                    for offset in 0..new_len {
                        output.push(format!(
                            "+{} {}",
                            padded(new_index + offset + 1, width),
                            line_text(new_lines[new_index + offset]),
                        ));
                    }
                }
                DiffOp::Replace {
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                } => {
                    if first_changed_line == 0 {
                        first_changed_line = new_index + 1;
                    }
                    for offset in 0..old_len {
                        output.push(format!(
                            "-{} {}",
                            padded(old_index + offset + 1, width),
                            line_text(old_lines[old_index + offset]),
                        ));
                    }
                    for offset in 0..new_len {
                        output.push(format!(
                            "+{} {}",
                            padded(new_index + offset + 1, width),
                            line_text(new_lines[new_index + offset]),
                        ));
                    }
                }
            }
        }
    }

    // A pure trailing deletion reports the line after the last kept line; the
    // new file may not have it, so clamp to its last line (or line 1 when it
    // is empty).
    if first_changed_line == 0 {
        (output.join("\n"), 0)
    } else {
        (
            output.join("\n"),
            first_changed_line.min(new_lines.len().max(1)),
        )
    }
}

/// A standard unified patch used by the UI (`---`/`+++`/`@@`).
fn generate_unified_patch(path: &str, old_content: &str, new_content: &str) -> String {
    let diff = TextDiff::from_lines(old_content, new_content);
    let mut unified = diff.unified_diff();
    unified.context_radius(CONTEXT_LINES).header(path, path);
    unified.to_string()
}

/// Render a 1-indexed line number, right-aligned to `width`.
fn padded(number: usize, width: usize) -> String {
    format!("{number:>width$}")
}

/// One line without its terminator.
fn line_text(line: &str) -> &str {
    line.strip_suffix('\n').unwrap_or(line)
}

/// The `isError` for an edit whose replacements reproduce the original text.
fn no_change_message(path: &str, edit_count: usize) -> String {
    if edit_count == 1 {
        format!(
            "No changes made to {path}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
        )
    } else {
        format!("No changes made to {path}. The replacements produced identical content.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(dir: &tempfile::TempDir) -> ToolContext {
        ToolContext::new(dir.path())
    }

    async fn edit(dir: &tempfile::TempDir, path: &str, edits: Value) -> ToolOutput {
        EditTool
            .execute(context(dir), json!({ "path": path, "edits": edits }))
            .await
    }

    async fn edit_one(
        dir: &tempfile::TempDir,
        path: &str,
        old_text: &str,
        new_text: &str,
    ) -> ToolOutput {
        edit(
            dir,
            path,
            json!([{ "oldText": old_text, "newText": new_text }]),
        )
        .await
    }

    fn read(dir: &tempfile::TempDir, path: &str) -> String {
        fs::read_to_string(dir.path().join(path)).unwrap()
    }

    fn details(output: &ToolOutput) -> &Value {
        output.details.as_ref().expect("details should be present")
    }

    #[tokio::test]
    async fn a_single_edit_replaces_a_unique_block() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();

        let output = edit_one(&dir, "notes.txt", "beta", "BETA").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(
            output.content,
            "Successfully replaced 1 block(s) in notes.txt."
        );
        assert_eq!(read(&dir, "notes.txt"), "alpha\nBETA\ngamma\n");

        let diff = details(&output)["diff"].as_str().unwrap();
        assert!(diff.contains("-2 beta"), "{diff}");
        assert!(diff.contains("+2 BETA"), "{diff}");
        assert!(diff.contains(" 1 alpha"), "{diff}");

        let patch = details(&output)["patch"].as_str().unwrap();
        assert!(
            patch.starts_with("--- notes.txt\n+++ notes.txt\n"),
            "{patch}"
        );
        assert!(patch.contains("@@"), "{patch}");
        assert!(patch.contains("-beta"), "{patch}");
        assert!(patch.contains("+BETA"), "{patch}");

        assert_eq!(details(&output)["firstChangedLine"], json!(2));
    }

    #[tokio::test]
    async fn the_first_changed_line_points_at_the_replacement() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lines.txt"), "a\nb\nc\nd\ne\n").unwrap();

        let output = edit_one(&dir, "lines.txt", "d", "D").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(details(&output)["firstChangedLine"], json!(4));
    }

    #[tokio::test]
    async fn blocks_of_different_sizes_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("multi.txt"), "keep\none\ntwo\nkeep\n").unwrap();

        let output = edit_one(&dir, "multi.txt", "one\ntwo", "ONE").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "multi.txt"), "keep\nONE\nkeep\n");
    }

    #[tokio::test]
    async fn a_missing_old_text_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();

        let output = edit_one(&dir, "notes.txt", "missing", "x").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Found 0 occurrences of edits[0] in notes.txt. The oldText must match exactly including all whitespace and newlines."
        );
        assert_eq!(read(&dir, "notes.txt"), "alpha\n");
    }

    #[tokio::test]
    async fn overlapping_occurrences_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "aaa\n").unwrap();

        let output = edit_one(&dir, "notes.txt", "aa", "b").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Found 2 occurrences of edits[0] in notes.txt. Each oldText must be unique. Please provide more context to make it unique."
        );
        assert_eq!(read(&dir, "notes.txt"), "aaa\n");
    }

    #[tokio::test]
    async fn a_repeated_old_text_reports_the_occurrence_count() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "same\nother\nsame\n").unwrap();

        let output = edit_one(&dir, "notes.txt", "same", "x").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Found 2 occurrences of edits[0] in notes.txt. Each oldText must be unique. Please provide more context to make it unique."
        );
        assert_eq!(read(&dir, "notes.txt"), "same\nother\nsame\n");
    }

    #[tokio::test]
    async fn an_empty_old_text_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();

        let output = edit_one(&dir, "notes.txt", "", "x").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "edits[0].oldText must not be empty in notes.txt."
        );
        assert_eq!(read(&dir, "notes.txt"), "alpha\n");
    }

    #[tokio::test]
    async fn overlapping_edits_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();

        let output = edit(
            &dir,
            "notes.txt",
            json!([
                { "oldText": "alpha\nbeta", "newText": "ab" },
                { "oldText": "beta\ngamma", "newText": "bg" },
            ]),
        )
        .await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "edits[0] and edits[1] overlap in notes.txt. Merge them into one edit or target disjoint regions."
        );
        assert_eq!(read(&dir, "notes.txt"), "alpha\nbeta\ngamma\n");
    }

    #[tokio::test]
    async fn adjacent_edits_are_allowed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\nbeta\n").unwrap();

        let output = edit(
            &dir,
            "notes.txt",
            json!([
                { "oldText": "alpha", "newText": "ALPHA" },
                { "oldText": "beta", "newText": "BETA" },
            ]),
        )
        .await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "ALPHA\nBETA\n");
    }

    #[tokio::test]
    async fn every_edit_matches_the_original_and_order_does_not_matter() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "one\ntwo\nthree\nfour\n").unwrap();

        // Reverse order, and the second replacement would break the first if
        // edits were applied incrementally.
        let output = edit(
            &dir,
            "notes.txt",
            json!([
                { "oldText": "three", "newText": "one" },
                { "oldText": "one", "newText": "three" },
            ]),
        )
        .await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "notes.txt"), "three\ntwo\none\nfour\n");
        assert_eq!(details(&output)["firstChangedLine"], json!(1));
    }

    #[tokio::test]
    async fn crlf_files_match_lf_old_text_and_keep_crlf() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("dos.txt"), "alpha\r\nbeta\r\ngamma\r\n").unwrap();

        let output = edit_one(&dir, "dos.txt", "beta\ngamma", "BETA\nGAMMA").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "dos.txt"), "alpha\r\nBETA\r\nGAMMA\r\n");
    }

    #[tokio::test]
    async fn mixed_line_endings_keep_every_untouched_byte() {
        let dir = tempfile::tempdir().unwrap();
        let original = "one\r\ntwo\nthree\r\nfour\n";
        fs::write(dir.path().join("mixed.txt"), original).unwrap();

        let output = edit_one(&dir, "mixed.txt", "three", "THREE").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "mixed.txt"), "one\r\ntwo\nTHREE\r\nfour\n");
    }

    #[tokio::test]
    async fn inserted_newlines_use_the_line_ending_of_the_replaced_line() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("dos.txt"), "a\r\nb\r\nc\r\n").unwrap();

        let output = edit_one(&dir, "dos.txt", "b", "B1\nB2").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "dos.txt"), "a\r\nB1\r\nB2\r\nc\r\n");
    }

    #[tokio::test]
    async fn lone_carriage_returns_are_preserved_and_used_for_new_lines() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("old-mac.txt"), "alpha\rbeta\r").unwrap();

        let unchanged = edit_one(&dir, "old-mac.txt", "beta", "BETA").await;
        assert!(!unchanged.is_error, "{}", unchanged.content);
        assert_eq!(read(&dir, "old-mac.txt"), "alpha\rBETA\r");

        let inserted = edit_one(&dir, "old-mac.txt", "alpha", "ALPHA\nONE").await;
        assert!(!inserted.is_error, "{}", inserted.content);
        assert_eq!(read(&dir, "old-mac.txt"), "ALPHA\rONE\rBETA\r");
    }

    #[tokio::test]
    async fn a_leading_bom_is_preserved_and_not_part_of_matches() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("bom.txt"), "\u{FEFF}alpha\nbeta\n").unwrap();

        let output = edit_one(&dir, "bom.txt", "alpha", "ALPHA").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(read(&dir, "bom.txt"), "\u{FEFF}ALPHA\nbeta\n");
        assert_eq!(details(&output)["firstChangedLine"], json!(1));
    }

    #[tokio::test]
    async fn identical_replacements_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();

        let output = edit_one(&dir, "notes.txt", "alpha", "alpha").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "No changes made to notes.txt. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
        );
    }

    #[tokio::test]
    async fn missing_files_are_an_error_and_are_not_created() {
        let dir = tempfile::tempdir().unwrap();

        let output = edit_one(&dir, "missing.txt", "a", "b").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Could not edit file: missing.txt. File not found."
        );
        assert!(!dir.path().join("missing.txt").exists());
    }

    #[tokio::test]
    async fn directories_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("nested")).unwrap();

        let output = edit_one(&dir, "nested", "a", "b").await;
        assert!(output.is_error);
        assert_eq!(
            output.content,
            "Could not edit file: nested. Path is a directory, not a file."
        );
    }

    #[tokio::test]
    async fn binary_files_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("blob.bin"), [0xff, 0xfe, 0x00]).unwrap();

        let output = edit_one(&dir, "blob.bin", "a", "b").await;
        assert!(output.is_error);
        assert!(output.content.contains("not valid UTF-8"));
    }

    #[tokio::test]
    async fn an_absolute_path_is_accepted_and_reported_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abs.txt");
        fs::write(&path, "alpha\n").unwrap();

        let output = edit_one(&dir, path.to_str().unwrap(), "alpha", "ALPHA").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(
            output.content,
            format!("Successfully replaced 1 block(s) in {}.", path.display())
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "ALPHA\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_original_mode_is_preserved() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        for mode in [0o640, 0o755] {
            let name = format!("mode-{mode:o}.sh");
            let path = dir.path().join(&name);
            fs::write(&path, "#!/bin/sh\necho hi\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

            let output = edit_one(&dir, &name, "echo hi", "echo bye").await;
            assert!(!output.is_error, "{}", output.content);

            let stored = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(stored & 0o777, mode, "mode after edit");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_readonly_directory_leaves_the_original_intact() {
        use std::os::unix::fs::PermissionsExt;

        if unsafe { libc::geteuid() } == 0 {
            // root ignores directory permissions.
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("locked.txt");
        fs::write(&target, "alpha\n").unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();

        let output = edit_one(&dir, "locked.txt", "alpha", "ALPHA").await;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

        assert!(output.is_error);
        assert!(
            output.content.starts_with("Could not write locked.txt"),
            "{}",
            output.content
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "alpha\n");
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(leftovers, ["locked.txt"]);
    }

    #[tokio::test]
    async fn concurrent_edits_of_disjoint_regions_both_survive() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("shared.txt"),
            "one\ntwo\nthree\nfour\nfive\n",
        )
        .unwrap();

        let (first, second) = tokio::join!(
            edit_one(&dir, "shared.txt", "one", "ONE"),
            edit_one(&dir, "shared.txt", "five", "FIVE"),
        );
        assert!(!first.is_error, "{}", first.content);
        assert!(!second.is_error, "{}", second.content);
        assert_eq!(read(&dir, "shared.txt"), "ONE\ntwo\nthree\nfour\nFIVE\n");
    }

    #[tokio::test]
    async fn empty_edits_and_empty_paths_are_argument_errors() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();

        let no_edits = edit(&dir, "notes.txt", json!([])).await;
        assert!(no_edits.is_error);
        assert!(
            no_edits
                .content
                .contains("edits must contain at least one replacement")
        );

        let no_path = edit(&dir, "", json!([{ "oldText": "a", "newText": "b" }])).await;
        assert!(no_path.is_error);
        assert!(no_path.content.contains("path must not be empty"));
    }

    #[tokio::test]
    async fn malformed_arguments_are_argument_errors() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();

        let wrong_type = edit(&dir, "notes.txt", json!("not an array")).await;
        assert!(wrong_type.is_error);
        assert!(
            wrong_type
                .content
                .contains("Invalid arguments for tool edit"),
            "{}",
            wrong_type.content
        );

        let missing_field = EditTool
            .execute(
                context(&dir),
                json!({ "path": "notes.txt", "edits": [{ "oldText": "a" }] }),
            )
            .await;
        assert!(missing_field.is_error);
        assert!(
            missing_field
                .content
                .contains("Invalid arguments for tool edit")
        );

        let not_an_object = EditTool.execute(context(&dir), json!("nope")).await;
        assert!(not_an_object.is_error);
        assert!(
            not_an_object
                .content
                .contains("Invalid arguments for tool edit")
        );
    }

    #[test]
    fn the_schema_matches_the_spec() {
        let schema = edit_parameters();
        assert_eq!(schema["required"], json!(["path", "edits"]));
        assert_eq!(
            schema["properties"]["edits"]["items"]["required"],
            json!(["oldText", "newText"])
        );
    }

    #[test]
    fn a_pure_trailing_deletion_clamps_the_first_changed_line() {
        let (diff, first) = generate_diff_string("a\nb\n", "a\n");
        assert_eq!(first, 1);
        assert_eq!(diff, " 1 a\n-2 b");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editing_a_symlink_updates_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, "alpha\nbeta\n").unwrap();
        std::os::unix::fs::symlink("target.txt", &link).unwrap();

        let output = edit_one(&dir, "link.txt", "beta", "BETA").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(
            output.content,
            "Successfully replaced 1 block(s) in link.txt."
        );
        assert!(
            fs::symlink_metadata(&link).unwrap().is_symlink(),
            "the symlink must survive the edit"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "alpha\nBETA\n");
        assert_eq!(fs::read_to_string(&link).unwrap(), "alpha\nBETA\n");
    }

    #[test]
    fn the_diff_reports_the_first_changed_line_of_the_new_file() {
        let (diff, first) = generate_diff_string("a\nb\nc\n", "a\nB\nc\n");
        assert_eq!(first, 2);
        assert_eq!(diff, " 1 a\n-2 b\n+2 B\n 3 c");
    }
}
