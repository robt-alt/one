use serde::Serialize;
use std::path::Path;

use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::{detect_legacy_data_dir, AppPaths};

const LEGACY_APP_IDENTIFIER_DIR: &str = "com.agentchat.desktop";

#[derive(Debug, Clone, Serialize)]
pub struct MigrationReport {
    pub migrated: bool,
    pub source_dir: String,
    pub copied_files: usize,
}

/// Non-destructively migrate data into the active AppData directory on first launch when no
/// database exists yet:
/// 1. First checks sibling pre-rename desktop directory (`com.agentchat.desktop/`) and carries
///    over the SQLite DB, `uploads/`, `models/` (zero-copy hardlink when supported), and `runtime/`.
/// 2. Falls back to the legacy `agent-wechat/data` directory if present.
pub fn migrate_legacy_if_needed(paths: &AppPaths) -> AppResult<MigrationReport> {
    if paths.db_path.is_file() {
        return Ok(MigrationReport {
            migrated: false,
            source_dir: String::new(),
            copied_files: 0,
        });
    }

    if let Some(parent) = paths.data_dir.parent() {
        let prev_dir = parent.join(LEGACY_APP_IDENTIFIER_DIR);
        if prev_dir != paths.data_dir && prev_dir.join("agent_wechat.sqlite3").is_file() {
            let mut report = import_from_legacy_dir(&prev_dir, paths)?;
            let prev_models = prev_dir.join("models");
            if prev_models.is_dir() {
                report.copied_files += copy_dir_non_destructive(&prev_models, &paths.models_dir, true)?;
            }
            let prev_runtime = prev_dir.join("runtime");
            if prev_runtime.is_dir() {
                report.copied_files += copy_dir_non_destructive(&prev_runtime, &paths.runtime_dir, false)?;
            }
            return Ok(report);
        }
    }

    let Some(legacy_dir) = detect_legacy_data_dir() else {
        return Ok(MigrationReport {
            migrated: false,
            source_dir: String::new(),
            copied_files: 0,
        });
    };
    import_from_legacy_dir(&legacy_dir, paths)
}

/// Copy a SQLite database and optional `uploads/` folder from `legacy_dir` into `paths`.
/// Never modifies or deletes anything in `legacy_dir`.
pub fn import_from_legacy_dir(legacy_dir: &Path, paths: &AppPaths) -> AppResult<MigrationReport> {
    let src_db = if legacy_dir.is_file() {
        legacy_dir.to_path_buf()
    } else {
        legacy_dir.join("agent_wechat.sqlite3")
    };
    if !src_db.is_file() {
        return Err(AppError::not_found("migration.db_not_found")
            .with_param("path", legacy_dir.to_string_lossy().to_string()));
    }

    paths.ensure_dirs()?;

    // Use SQLite online backup API so WAL state is cleanly consolidated into the destination file
    // without locking or mutating the live source database.
    {
        let src_conn = rusqlite::Connection::open_with_flags(
            &src_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let mut dst_conn = rusqlite::Connection::open(&paths.db_path)?;
        let backup = rusqlite::backup::Backup::new(&src_conn, &mut dst_conn)?;
        backup.run_to_completion(100, std::time::Duration::from_millis(5), None)?;
    }

    let mut copied_files = 1usize;
    let src_root = src_db.parent().unwrap_or(legacy_dir);
    let src_uploads = src_root.join("uploads");
    if src_uploads.is_dir() {
        copied_files += copy_dir_non_destructive(&src_uploads, &paths.uploads_dir, false)?;
    }

    Ok(MigrationReport {
        migrated: true,
        source_dir: src_root.to_string_lossy().into_owned(),
        copied_files,
    })
}

fn copy_dir_non_destructive(src: &Path, dst: &Path, prefer_hardlink: bool) -> AppResult<usize> {
    std::fs::create_dir_all(dst)?;
    let mut count = 0usize;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_symlink() {
            if !dst_path.exists() && std::fs::symlink_metadata(&dst_path).is_err() {
                if copy_symlink(&src_path, &dst_path).is_ok() {
                    count += 1;
                }
            }
        } else if file_type.is_dir() {
            count += copy_dir_non_destructive(&src_path, &dst_path, prefer_hardlink)?;
        } else if file_type.is_file() {
            if !dst_path.exists() {
                if prefer_hardlink && std::fs::hard_link(&src_path, &dst_path).is_ok() {
                    count += 1;
                } else {
                    std::fs::copy(&src_path, &dst_path)?;
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

#[cfg(unix)]
fn copy_symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    let target = std::fs::read_link(src)?;
    std::os::unix::fs::symlink(target, dst)
}

#[cfg(not(unix))]
fn copy_symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_file() {
        std::fs::copy(src, dst).map(|_| ())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_sibling_com_agentchat_desktop_dir_non_destructively() {
        let tmp = tempfile::tempdir().unwrap();
        let old_dir = tmp.path().join(LEGACY_APP_IDENTIFIER_DIR);
        let new_dir = tmp.path().join("com.one.desktop");

        let old_paths = AppPaths::from_data_dir(old_dir.clone());
        old_paths.ensure_dirs().unwrap();
        {
            let conn = rusqlite::Connection::open(&old_paths.db_path).unwrap();
            conn.execute_batch("CREATE TABLE kv (k TEXT); INSERT INTO kv VALUES ('ok');")
                .unwrap();
        }
        std::fs::write(old_paths.uploads_dir.join("pic.png"), b"img-bytes").unwrap();
        std::fs::write(old_paths.models_dir.join("demo.gguf"), b"gguf-bytes").unwrap();
        std::fs::write(old_paths.runtime_dir.join("cli.bin"), b"cli-bytes").unwrap();

        let new_paths = AppPaths::from_data_dir(new_dir.clone());
        let report = migrate_legacy_if_needed(&new_paths).unwrap();
        assert!(report.migrated);
        assert!(new_paths.db_path.is_file());
        assert_eq!(
            std::fs::read(new_paths.uploads_dir.join("pic.png")).unwrap(),
            b"img-bytes"
        );
        assert_eq!(
            std::fs::read(new_paths.models_dir.join("demo.gguf")).unwrap(),
            b"gguf-bytes"
        );
        assert_eq!(
            std::fs::read(new_paths.runtime_dir.join("cli.bin")).unwrap(),
            b"cli-bytes"
        );
        // Source directory remains completely untouched.
        assert!(old_paths.db_path.is_file());

        // Subsequent launch skips migration once new DB exists.
        let second = migrate_legacy_if_needed(&new_paths).unwrap();
        assert!(!second.migrated);
    }
}
