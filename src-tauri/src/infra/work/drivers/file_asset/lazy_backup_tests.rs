use super::*;
use crate::domain::work::IsolationMode;
use crate::infra::work::driver::WorkDriver;
use crate::infra::work::drivers::file_asset::FileAssetDriver;
use crate::shared::paths::AppPaths;
use std::sync::atomic::AtomicBool;

#[test]
fn lazy_inplace_backs_up_only_touched_files_and_restores_cleanly_on_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let big_dir = tmp.path().join("big_non_git");
    std::fs::create_dir_all(big_dir.join("src")).unwrap();
    for i in 0..8 {
        std::fs::write(big_dir.join(format!("src/file_{i}.txt")), format!("orig-{i}")).unwrap();
    }
    let paths = AppPaths::from_data_dir(tmp.path().join("data"));
    let driver = FileAssetDriver;
    let cancel = AtomicBool::new(false);

    // Oversized non-Git folder in InPlace mode -> instant lazy_inplace (<1ms, 0 copied files)
    let sb = driver
        .prepare_sandbox_with_limits(
            "wu_lazy_1",
            &big_dir,
            &IsolationMode::InPlace,
            &paths,
            5,
            10 * 1024 * 1024,
            &cancel,
            None,
        )
        .unwrap();
    assert_eq!(sb.meta.get("lazy_inplace").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(sb.sandbox_path, big_dir);
    let sb_root = PathBuf::from(sb.meta.get("sandbox_root").unwrap().as_str().unwrap());

    // Path traversal outside target_cwd is ignored safely
    assert_eq!(
        backup_paths_before_write(&big_dir, &sb_root, &["../../etc/passwd".to_string()]),
        0
    );

    // Pre-write backup of 1 modified existing file + 1 newly created file (7 untouched files never copied!)
    let count = backup_paths_before_write(
        &big_dir,
        &sb_root,
        &[
            "src/file_2.txt".to_string(),
            big_dir.join("new_dir/created.txt").to_string_lossy().into_owned(),
        ],
    );
    assert_eq!(count, 2);
    assert!(lazy_backups_dir(&sb_root).join("src/file_2.txt").is_file());
    assert!(!lazy_backups_dir(&sb_root).join("src/file_0.txt").exists());

    // Simulate CLI edits
    std::fs::write(big_dir.join("src/file_2.txt"), "edited-by-agent").unwrap();
    std::fs::create_dir_all(big_dir.join("new_dir")).unwrap();
    std::fs::write(big_dir.join("new_dir/created.txt"), "brand-new").unwrap();

    // Simulate a post-turn telemetry-only edit on an existing file without pre-write approval
    std::fs::write(big_dir.join("src/file_5.txt"), "unverified-edit").unwrap();
    record_post_turn_paths(&big_dir, &sb_root, &["src/file_5.txt".to_string()]);

    // Checkpoint captures the 3 tracked changed files with full diff preview
    let cp = driver.capture_checkpoint(&sb, 1).unwrap();
    assert_eq!(cp.artifacts.len(), 3);
    let preview = driver
        .read_artifact_preview(&sb, "src/file_2.txt", "r0", "r1")
        .unwrap();
    assert_eq!(preview.change_kind, "modified");
    assert!(preview.diff_text.contains("-orig-2"));
    assert!(preview.diff_text.contains("+edited-by-agent"));

    // Rollback to r0: restores verified backup of file_2, deletes verified new file,
    // and NEVER blindly deletes an unverified post-turn file (src/file_5.txt)!
    driver.restore_checkpoint(&sb, "r0").unwrap();
    assert_eq!(
        std::fs::read_to_string(big_dir.join("src/file_2.txt")).unwrap(),
        "orig-2"
    );
    assert!(!big_dir.join("new_dir/created.txt").exists());
    assert!(!big_dir.join("new_dir").exists());
    assert!(
        big_dir.join("src/file_5.txt").is_file(),
        "Rollback must never blindly delete a file without a pre-write verification record"
    );
}

#[test]
fn single_child_git_parent_gets_blank_sandbox_or_lazy_inplace_while_multi_repo_blocks_inplace() {
    let tmp = tempfile::tempdir().unwrap();
    let single_parent = tmp.path().join("skydive_like");
    std::fs::create_dir_all(single_parent.join("freefall/.git")).unwrap();
    std::fs::write(single_parent.join("freefall/huge.txt"), "do-not-copy").unwrap();

    let paths = AppPaths::from_data_dir(tmp.path().join("data"));
    let driver = FileAssetDriver;

    // 1 child .git repo + Sandbox -> instant Blank Isolated Sandbox (never copies sibling repo)
    let blank_sb = driver
        .prepare_sandbox("wu_single_blank", &single_parent, &IsolationMode::Sandbox, &paths)
        .unwrap();
    assert_eq!(
        blank_sb.meta.get("blank_sandbox").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert!(!blank_sb.sandbox_path.join("freefall").exists());

    // 1 child .git repo + explicit InPlace -> instant lazy_inplace (zero eager copy)
    let lazy_sb = driver
        .prepare_sandbox("wu_single_lazy", &single_parent, &IsolationMode::InPlace, &paths)
        .unwrap();
    assert_eq!(
        lazy_sb.meta.get("lazy_inplace").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(lazy_sb.sandbox_path, single_parent);

    // 2+ child .git repos + InPlace -> still strictly blocked as aggregate workspace
    let multi_parent = tmp.path().join("multi_work");
    std::fs::create_dir_all(multi_parent.join("repo_a/.git")).unwrap();
    std::fs::create_dir_all(multi_parent.join("repo_b/.git")).unwrap();
    let err = driver
        .prepare_sandbox("wu_multi_inplace", &multi_parent, &IsolationMode::InPlace, &paths)
        .unwrap_err();
    assert_eq!(err.code, "work.aggregate_workspace_blocked");
}
