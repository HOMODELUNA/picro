//! In-process serialization of file mutations by path (spec section 8.4).
//!
//! `edit` and, in the next ticket, `write` must not race each other on the same
//! file: a read/apply/write sequence that interleaves with another mutation
//! loses one of the two results. Mutations therefore run under
//! [`with_file_lock`], which hands out one mutex per canonical absolute path so
//! that different files still proceed in parallel.
//!
//! The lock is process-local by design; external writers are out of scope.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Per-path mutexes, keyed by canonical absolute path.
fn registry() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Run `f` while holding the mutation lock for `path`.
///
/// Callers must be on a blocking thread: the lock is a `std::sync::Mutex`, so
/// acquiring it from an async task would stall the runtime. `edit` calls this
/// inside `tokio::task::spawn_blocking`, and `write` will do the same.
///
/// The lock is **not reentrant**: `f` must not call `with_file_lock` again for
/// the same file, not even through another spelling of its path (the key is
/// canonical), or it deadlocks on the per-path mutex.
pub(crate) fn with_file_lock<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    let key = lock_key(path);
    let mutex = {
        let mut registry = lock(registry());
        Arc::clone(registry.entry(key).or_default())
    };
    // A poisoned mutex only means another mutation panicked; the file was left
    // either fully rewritten or untouched, so keep going with the guard.
    let _guard: MutexGuard<'_, ()> = lock(&mutex);
    f()
}

/// Canonicalize when possible so `./a.txt` and `/work/a.txt` share one lock.
///
/// A path that does not exist yet (the `write` tool creates files) is resolved
/// through its nearest existing ancestor: canonicalize the parent, then append
/// the missing components. `sub/../x.txt` therefore shares the key of `x.txt`
/// even before the file exists.
fn lock_key(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };

    let mut missing = Vec::new();
    let mut current = absolute.as_path();
    loop {
        if let Ok(canonical) = fs::canonicalize(current) {
            return missing
                .iter()
                .rev()
                .fold(canonical, |directory, name| directory.join(name));
        }
        let Some(name) = current.file_name() else {
            break;
        };
        missing.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent;
    }

    normalize_lexically(&absolute)
}

/// Resolve `.` and `..` without touching the file system.
fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component);
                }
            }
            other => normalized.push(other),
        }
    }
    normalized
}

/// Acquire a mutex, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_same_path_is_serialized() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        fs::write(&path, "x").unwrap();

        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                scope.spawn(move || {
                    with_file_lock(&path, || {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        std::thread::yield_now();
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                });
            }
        });

        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn different_paths_run_in_parallel() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a.txt");
        let second = dir.path().join("b.txt");
        fs::write(&first, "a").unwrap();
        fs::write(&second, "b").unwrap();

        // Same lock key for the same file, different keys across files.
        assert_eq!(lock_key(&first), lock_key(&first));
        assert_ne!(lock_key(&first), lock_key(&second));
    }

    #[test]
    fn spellings_of_a_missing_path_share_one_lock_key() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let base = dir.path().join("x.txt");
        let dotted = dir.path().join("./x.txt");
        let parented = dir.path().join("sub/../x.txt");

        assert_eq!(lock_key(&base), lock_key(&dotted));
        assert_eq!(lock_key(&base), lock_key(&parented));

        // An existing file and every spelling of it agree too.
        fs::write(&base, "x").unwrap();
        assert_eq!(lock_key(&base), lock_key(&dotted));
        assert_eq!(lock_key(&base), lock_key(&parented));
    }

    #[test]
    fn a_missing_directory_is_normalized_lexically() {
        let dir = tempfile::tempdir().unwrap();
        let canonical_dir = fs::canonicalize(dir.path()).unwrap();
        let plain = canonical_dir.join("gone.txt");

        assert_eq!(
            lock_key(&plain),
            lock_key(&canonical_dir.join("./gone.txt"))
        );
        // Neither `new` nor the file exists, so the `..` is resolved lexically.
        assert_eq!(
            lock_key(&plain),
            lock_key(&canonical_dir.join("new/../gone.txt"))
        );
    }

    #[test]
    fn a_missing_path_under_an_existing_directory_is_absolute() {
        let dir = tempfile::tempdir().unwrap();
        let key = lock_key(&dir.path().join("gone.txt"));
        assert!(key.is_absolute(), "{} should be absolute", key.display());
        assert!(key.ends_with("gone.txt"));
    }
}
