//! `@file` argument processing for the first user message (spec sections 3.1
//! and 4.7).
//!
//! v1 only supports text files. Each file becomes one `<file name="...">`
//! block, empty files are skipped, and images are rejected with the spec
//! message instead of being attached. Binary or invalid UTF-8 content is
//! reported instead of being sent as mojibake.

use std::path::{Component, Path, PathBuf};

use crate::cli::Cli;
use crate::error::AppError;
use crate::prompt;

/// Image extensions rejected before decoding, so an image with a missing or
/// unusual signature still reports the spec error rather than being sent as
/// text.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Process the command line's `@file` arguments in command-line order.
///
/// Returns the concatenated text blocks, or an empty string when there are no
/// file arguments or every file was empty.
pub fn process_cli(cli: &Cli) -> Result<String, AppError> {
    let args = cli.file_args().collect::<Vec<_>>();
    if args.is_empty() {
        return Ok(String::new());
    }
    process(&prompt::current_dir()?, args)
}

/// Process `@file` arguments relative to `cwd`, returning pi's text blocks.
///
/// A missing, unreadable, or directory path is an argument error; the caller
/// stops before building a request. Zero-byte files are skipped so an empty
/// editor buffer does not add an empty block.
pub fn process<'a>(
    cwd: &Path,
    args: impl IntoIterator<Item = &'a str>,
) -> Result<String, AppError> {
    let mut text = String::new();
    for arg in args {
        let path = resolve(cwd, arg);
        let display = path.display();
        let metadata = std::fs::metadata(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                AppError::argument(format!("file not found: {display}"))
            } else {
                AppError::runtime(format!("cannot read file {display}: {err}"))
            }
        })?;

        if metadata.is_dir() {
            return Err(AppError::argument(format!("{display} is a directory")));
        }
        if metadata.len() == 0 {
            continue;
        }

        let bytes = std::fs::read(&path)
            .map_err(|err| AppError::runtime(format!("cannot read file {display}: {err}")))?;
        if is_image(&path, &bytes) {
            return Err(AppError::plain("image input is not supported"));
        }

        let content = std::str::from_utf8(&bytes)
            .map_err(|_| AppError::argument(format!("cannot include {display}: not UTF-8 text")))?;
        if content.as_bytes().contains(&0) {
            return Err(AppError::argument(format!(
                "cannot include {display}: binary file"
            )));
        }

        let content = content.strip_prefix('\u{feff}').unwrap_or(content);
        text.push_str(&format!("<file name=\"{display}\">\n{content}\n</file>\n"));
    }
    Ok(text)
}

/// Resolve a user-supplied path against `cwd`, expanding a leading `~`.
fn resolve(cwd: &Path, arg: &str) -> PathBuf {
    let expanded = expand_tilde(arg);
    let path = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    normalize(&path)
}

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

/// Lexically remove `.` and resolvable `..` components so the block always
/// carries a clean absolute path. Symlinks are left alone: pi reports the
/// resolved path, not the canonical one.
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Reject images by extension or signature; svg is text and stays supported.
fn is_image(path: &Path, bytes: &[u8]) -> bool {
    let by_extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMAGE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        });
    by_extension || has_image_signature(bytes)
}

fn has_image_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        || bytes.starts_with(&[0xff, 0xd8, 0xff])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
        || bytes.starts_with(b"BM")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn temp() -> TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[test]
    fn text_files_become_blocks_with_absolute_paths() {
        let dir = temp();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "hello").unwrap();

        let text = process(dir.path(), ["notes.txt"]).unwrap();
        assert_eq!(
            text,
            format!("<file name=\"{}\">\nhello\n</file>\n", path.display())
        );
    }

    #[test]
    fn absolute_arguments_keep_their_absolute_path() {
        let dir = temp();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "hello").unwrap();

        let text = process(Path::new("/nowhere"), [path.to_str().unwrap()]).unwrap();
        assert!(text.starts_with(&format!("<file name=\"{}\">", path.display())));
    }

    #[test]
    fn a_trailing_newline_in_the_content_matches_pi_without_doubling_the_close() {
        let dir = temp();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "hello\n").unwrap();

        let text = process(dir.path(), ["notes.txt"]).unwrap();
        assert_eq!(
            text,
            format!("<file name=\"{}\">\nhello\n\n</file>\n", path.display())
        );
    }

    #[test]
    fn a_utf8_bom_is_stripped() {
        let dir = temp();
        std::fs::write(dir.path().join("notes.txt"), b"\xef\xbb\xbfhello").unwrap();

        let text = process(dir.path(), ["notes.txt"]).unwrap();
        assert!(text.contains("\nhello\n</file>\n"));
        assert!(!text.contains('\u{feff}'));
    }

    #[test]
    fn empty_files_are_skipped() {
        let dir = temp();
        std::fs::write(dir.path().join("empty.txt"), "").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "hello").unwrap();

        let text = process(dir.path(), ["empty.txt", "notes.txt"]).unwrap();
        assert_eq!(text.matches("<file ").count(), 1);
        assert!(text.contains("notes.txt"));

        assert_eq!(process(dir.path(), ["empty.txt"]).unwrap(), "");
    }

    #[test]
    fn missing_files_are_argument_errors() {
        let dir = temp();
        let err = process(dir.path(), ["missing.txt"]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("file not found"));
        assert!(
            err.to_string()
                .contains(&dir.path().join("missing.txt").display().to_string())
        );
    }

    #[test]
    fn directories_are_rejected() {
        let dir = temp();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let err = process(dir.path(), ["sub"]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("is a directory"));
    }

    #[test]
    fn images_are_rejected_by_extension_or_signature() {
        let dir = temp();
        std::fs::write(dir.path().join("picture.png"), b"not really a png").unwrap();
        let err = process(dir.path(), ["picture.png"]).unwrap_err();
        assert_eq!(err.to_string(), "picro: image input is not supported");
        assert_eq!(err.exit_code(), 1);

        std::fs::write(
            dir.path().join("picture.dat"),
            [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13],
        )
        .unwrap();
        let err = process(dir.path(), ["picture.dat"]).unwrap_err();
        assert_eq!(err.to_string(), "picro: image input is not supported");
    }

    #[test]
    fn invalid_utf8_and_binary_content_are_rejected() {
        let dir = temp();
        std::fs::write(dir.path().join("latin1.txt"), [0xff, 0xfe, 0x41]).unwrap();
        let err = process(dir.path(), ["latin1.txt"]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("not UTF-8"));

        std::fs::write(dir.path().join("binary.bin"), b"abc\0def").unwrap();
        let err = process(dir.path(), ["binary.bin"]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("binary file"));
    }

    #[test]
    fn multiple_files_keep_command_line_order() {
        let dir = temp();
        std::fs::write(dir.path().join("one.txt"), "one").unwrap();
        std::fs::write(dir.path().join("two.txt"), "two").unwrap();

        let text = process(dir.path(), ["one.txt", "two.txt"]).unwrap();
        let first = text.find("one.txt").unwrap();
        let second = text.find("two.txt").unwrap();
        assert!(first < second);
    }

    #[test]
    fn relative_dot_components_are_normalized() {
        let dir = temp();
        std::fs::write(dir.path().join("notes.txt"), "hello").unwrap();

        let text = process(dir.path(), ["./sub/../notes.txt"]).unwrap();
        assert!(text.contains(&format!(
            "<file name=\"{}\">",
            dir.path().join("notes.txt").display()
        )));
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
