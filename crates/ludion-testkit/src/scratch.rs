//! Temporary folders that remove themselves.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A new folder under [`std::env::temp_dir`], removed when dropped.
///
/// A test that fails keeps its folder, so it can be read: dropping while the thread is panicking
/// prints the path instead of removing it. A folder that cannot be removed is printed too, never a
/// panic. Declare it before whatever writes into it (or hand both to [`ScratchDir::holding`]), so
/// that the writer is dropped first.
///
/// ```
/// use ludion_testkit::ScratchDir;
///
/// let dir = ScratchDir::new("doc-example");
/// std::fs::write(dir.join("note.txt"), "hi")?;
/// let path = dir.path().to_path_buf();
/// drop(dir);
/// assert!(!path.exists());
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    /// Creates an empty folder named `ludion-<name>-<process>-<counter>`.
    ///
    /// # Panics
    ///
    /// If the folder cannot be created.
    pub fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("ludion-{name}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self { path },
                // Left by an earlier process that had the same id.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("cannot create {}: {error}", path.display()),
            }
        }
    }

    /// The folder.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Ties this folder to `value`, which is dropped first.
    pub fn holding<T>(self, value: T) -> Scratched<T> {
        Scratched { value, dir: self }
    }
}

impl Deref for ScratchDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("scratch folder kept: {}", self.path.display());
            return;
        }
        // Windows refuses while another process (an indexer, a scanner) still holds a file.
        for attempt in 1..=5 {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => return,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(error) if attempt == 5 => {
                    eprintln!(
                        "scratch folder not removed: {}: {error}",
                        self.path.display()
                    );
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20 * attempt)),
            }
        }
    }
}

/// A value and the [`ScratchDir`] it works in, for a helper that returns something which must not
/// outlive its folder. Dereferences to the value.
///
/// ```
/// use ludion_testkit::ScratchDir;
///
/// let dir = ScratchDir::new("doc-holding");
/// let file = dir.join("log.txt");
/// let log = dir.holding(vec![file]).map(|files| files.len());
/// assert_eq!(*log, 1);
/// ```
#[derive(Debug)]
pub struct Scratched<T> {
    // Declared first, so dropped first.
    value: T,
    dir: ScratchDir,
}

impl<T> Scratched<T> {
    /// Replaces the value, keeping the folder.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Scratched<U> {
        let Self { value, dir } = self;
        dir.holding(f(value))
    }

    /// The value and its folder, for a call that takes the value by value.
    pub fn into_parts(self) -> (T, ScratchDir) {
        (self.value, self.dir)
    }
}

impl<T> Deref for Scratched<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Scratched<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_folder_is_gone_with_what_it_holds() {
        let dir = ScratchDir::new("scratch-drop");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), "x").unwrap();
        let path = dir.path().to_path_buf();
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn a_panic_keeps_the_folder() {
        let dir = ScratchDir::new("scratch-panic");
        let path = dir.path().to_path_buf();
        let caught = std::panic::catch_unwind(move || {
            let _held = dir;
            panic!("on purpose");
        });
        assert!(caught.is_err() && path.is_dir());
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn two_of_one_name_differ() {
        let (a, b) = (
            ScratchDir::new("scratch-twin"),
            ScratchDir::new("scratch-twin"),
        );
        assert_ne!(a.path(), b.path());
    }

    #[test]
    fn a_held_value_is_dropped_before_its_folder() {
        struct WritesOnDrop(PathBuf);
        impl Drop for WritesOnDrop {
            fn drop(&mut self) {
                std::fs::write(self.0.join("last"), "x").expect("the folder is still there");
            }
        }
        let dir = ScratchDir::new("scratch-order");
        let path = dir.path().to_path_buf();
        let writer = WritesOnDrop(path.clone());
        drop(dir.holding(writer));
        assert!(!path.exists());
    }
}
