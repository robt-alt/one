use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::shared::error::{AppError, AppResult};

/// Exclusive OS-level directory lock backed by `<data_dir>/one.lock` (D86 / T-P0-05).
/// Held for the entire lifetime of the owning Core instance; never deleted while held so
/// competing processes always contend on the exact same inode/file identity.
pub struct DirectoryLock {
    path: PathBuf,
    file: File,
}

impl DirectoryLock {
    /// Acquire an exclusive non-blocking OS lock on `<data_dir>/one.lock`.
    pub fn acquire(data_dir: &Path) -> AppResult<Self> {
        std::fs::create_dir_all(data_dir)?;
        let canonical_dir = data_dir
            .canonicalize()
            .unwrap_or_else(|_| data_dir.to_path_buf());
        let lock_path = canonical_dir.join("one.lock");

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|e| {
                AppError::with_detail(
                    "core.lock_io_error",
                    format!("Failed to open {}: {e}", lock_path.display()),
                )
            })?;

        match file.try_lock() {
            Ok(()) => Ok(Self {
                path: lock_path,
                file,
            }),
            Err(TryLockError::WouldBlock) => Err(AppError::with_detail(
                "core.lock_held",
                format!(
                    "Another One Core instance already holds {}",
                    lock_path.display()
                ),
            )),
            Err(TryLockError::Error(e)) => Err(AppError::with_detail(
                "core.lock_io_error",
                format!("OS lock failed for {}: {e}", lock_path.display()),
            )),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn exclusive_directory_lock_blocks_second_holder_and_releases_on_drop() {
        let tmp = TempDir::new().expect("tempdir");
        let dir_a = tmp.path().join("dir_a");
        let dir_b = tmp.path().join("dir_b");

        let lock_a1 = DirectoryLock::acquire(&dir_a).expect("first acquire succeeds");
        let err = DirectoryLock::acquire(&dir_a)
            .err()
            .expect("second acquire on same dir must fail");
        assert_eq!(err.code, "core.lock_held");

        // Independent directory succeeds concurrently
        let _lock_b = DirectoryLock::acquire(&dir_b).expect("independent dir succeeds");

        // Releasing first lock allows immediate re-acquire
        drop(lock_a1);
        let _lock_a2 = DirectoryLock::acquire(&dir_a).expect("re-acquire after drop succeeds");
    }
}
