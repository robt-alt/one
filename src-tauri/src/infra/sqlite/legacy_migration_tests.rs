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
