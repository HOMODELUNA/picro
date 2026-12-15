//! Atomic file replacement shared by `edit` and `write` (spec sections 8.4–8.5).
//!
//! The new content goes to a temporary file in the target's own directory,
//! which is flushed, given the caller's permission bits, and renamed onto the
//! target. A failed write leaves the original file untouched and drops the
//! temporary file; the rename itself is atomic, so no reader ever observes a
//! partially written file.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Replace `path` atomically with `content`.
///
/// `permissions` is applied to the replacement before the rename; `None` keeps
/// the temporary file's own mode.
pub(crate) fn write_atomically(
    path: &Path,
    content: &str,
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(content.as_bytes())?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    if let Some(permissions) = permissions {
        fs::set_permissions(temp.path(), permissions)?;
    }

    // A failed rename drops the temporary file (and only that), so the original
    // stays intact.
    temp.persist(path).map(|_| ()).map_err(|err| err.error)
}

/// Copy the original permission bits onto the replacement file (Unix keeps the
/// `0o777` and setuid/setgid/sticky bits).
#[cfg(unix)]
pub(crate) fn preserved_permissions(metadata: &fs::Metadata) -> fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    fs::Permissions::from_mode(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
pub(crate) fn preserved_permissions(metadata: &fs::Metadata) -> fs::Permissions {
    metadata.permissions()
}

/// Permission bits for a file that does not exist yet: on Unix the mode a plain
/// `create` produces (`0o666` masked by the umask). Elsewhere `None`, leaving
/// the platform default in place.
#[cfg(unix)]
pub(crate) fn default_permissions() -> Option<fs::Permissions> {
    use std::os::unix::fs::PermissionsExt;
    Some(fs::Permissions::from_mode(0o666 & !current_umask() & 0o777))
}

#[cfg(not(unix))]
pub(crate) fn default_permissions() -> Option<fs::Permissions> {
    None
}

/// Read the process umask.
///
/// The only portable way is to set it, which briefly changes process-wide
/// state; probes are serialized so picro's own writes cannot observe each
/// other's temporary zero.
#[cfg(unix)]
fn current_umask() -> u32 {
    use std::sync::{Mutex, OnceLock};

    static PROBE: OnceLock<Mutex<()>> = OnceLock::new();
    let probe = PROBE.get_or_init(|| Mutex::new(()));
    let _guard = probe.lock().unwrap_or_else(|poison| poison.into_inner());

    // SAFETY: `umask` only reads and writes the process umask and cannot fail.
    let previous = unsafe { libc::umask(0) };
    unsafe { libc::umask(previous) };
    // `mode_t` is already `u32` on Linux but narrower on some Unix targets, so
    // the conversion is only redundant on some platforms.
    #[allow(clippy::useless_conversion)]
    u32::from(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[cfg(unix)]
    #[test]
    fn the_replacement_carries_the_requested_mode_and_leaves_no_temporary_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("original.txt");
        fs::write(&target, "original").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();

        write_atomically(
            &target,
            "replacement",
            Some(preserved_permissions(&fs::metadata(&target).unwrap())),
        )
        .unwrap();

        assert_eq!(fs::read_to_string(&target).unwrap(), "replacement");
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        assert_eq!(entries(dir.path()), ["original.txt"]);
    }

    #[test]
    fn a_failed_rename_leaves_the_original_intact_and_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        // The target is a non-empty directory, so the rename cannot succeed.
        let target = dir.path().join("occupado");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("child.txt"), "child").unwrap();

        assert!(write_atomically(&target, "content", None).is_err());
        assert_eq!(
            fs::read_to_string(target.join("child.txt")).unwrap(),
            "child"
        );
        assert_eq!(entries(dir.path()), ["occupado"]);
    }

    #[test]
    fn a_missing_directory_is_an_error_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("missing/file.txt");

        assert!(write_atomically(&target, "content", None).is_err());
        assert!(!target.exists());
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn the_default_mode_follows_the_umask_and_is_never_executable() {
        use std::os::unix::fs::PermissionsExt;

        let permissions = default_permissions().expect("unix has a default mode");
        let mode = permissions.mode();
        assert_eq!(mode & 0o111, 0);
        assert_eq!(mode & 0o600, 0o600);
        assert_eq!(mode, 0o666 & !current_umask() & 0o777);
    }
}
