use super::*;
use crate::shared::paths::AppPaths;
use serde_json::{Map, Value};
use tempfile::TempDir;

fn test_git_author_env() -> Vec<(&'static str, String)> {
    vec![
        ("GIT_AUTHOR_NAME", "One Test".to_string()),
        ("GIT_AUTHOR_EMAIL", "test@one.local".to_string()),
        ("GIT_COMMITTER_NAME", "One Test".to_string()),
        ("GIT_COMMITTER_EMAIL", "test@one.local".to_string()),
    ]
}

fn init_temp_git_repo() -> (TempDir, PathBuf, AppPaths) {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).expect("create repo dir");
    let paths = AppPaths::from_data_dir(tmp.path().join("data"));
    paths.ensure_dirs().expect("ensure app paths");

    let env = test_git_author_env();
    run_git_ok(&root, &["init", "-b", "main"], &[]).expect("git init");
    std::fs::write(root.join("shared.txt"), "base-line\n").expect("write shared");
    run_git_ok(&root, &["add", "-A"], &[]).expect("git add");
    run_git_ok(&root, &["commit", "-m", "initial"], &env).expect("git commit");
    (tmp, root, paths)
}

#[test]
fn squash_merge_failure_preserves_main_repo_untracked_user_files() {
    let (_tmp, repo_root, paths) = init_temp_git_repo();
    let driver = GitWorkDriver;

    let handle = driver
        .prepare_sandbox("unit_1", &repo_root, &IsolationMode::Sandbox, &paths)
        .expect("prepare sandbox");

    // 1. Modify shared.txt inside the isolated sandbox worktree.
    std::fs::write(handle.sandbox_path.join("shared.txt"), "sandbox-version\n")
        .expect("write sandbox change");

    // 2. Make a conflicting commit on main so `git merge --squash` fails cleanly.
    let env = test_git_author_env();
    std::fs::write(repo_root.join("shared.txt"), "main-conflicting-version\n")
        .expect("write main conflict");
    run_git_ok(&repo_root, &["add", "-A"], &[]).expect("add main conflict");
    run_git_ok(&repo_root, &["commit", "-m", "main conflict"], &env).expect("commit main conflict");

    // 3. Deliver with conflict -> must fail and restore main repo tracked state cleanly.
    let err = driver
        .deliver(
            &handle,
            &DeliveryOptions {
                mode: "squash".to_string(),
                commit_message: "deliver conflict".to_string(),
                apply_deletes: true,
                cleanup_sandbox: false,
                target_subdir: String::new(),
            },
        )
        .expect_err("conflicting squash merge must return error");
    assert!(!err.code.is_empty());
    assert_eq!(
        std::fs::read_to_string(repo_root.join("shared.txt")).unwrap(),
        "main-conflicting-version\n"
    );

    // 4. Verify rollback with concurrent untracked file preserves user file byte-for-byte.
    let user_note = repo_root.join("my_unsaved_notes.txt");
    std::fs::write(&user_note, "precious user draft").expect("write user note");
    let branch = handle
        .meta
        .get("branch")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();
    let merge_res = run_git_ok(&repo_root, &["merge", "--squash", &branch], &[]);
    assert!(merge_res.is_err(), "expected merge conflict");
    let _ = run_git(&repo_root, &["reset", "--merge"], &[]);
    assert_eq!(
        std::fs::read_to_string(&user_note).expect("user untracked file must survive rollback"),
        "precious user draft"
    );
}

#[test]
fn restore_checkpoint_preserves_untracked_files_in_place_but_cleans_isolated_sandbox() {
    let (_tmp, repo_root, paths) = init_temp_git_repo();
    let driver = GitWorkDriver;

    // 1. InPlace handle (points directly to user's main repo)
    let inplace_handle = driver
        .prepare_sandbox("unit_inplace", &repo_root, &IsolationMode::InPlace, &paths)
        .expect("prepare inplace");
    assert!(!is_managed_isolated_worktree(&inplace_handle));

    let cp_inplace = driver
        .capture_checkpoint(&inplace_handle, 1)
        .expect("capture inplace checkpoint");

    // Modify tracked file and add a user untracked file in main repo
    std::fs::write(repo_root.join("shared.txt"), "dirty-tracked\n").expect("dirty tracked");
    let user_untracked = repo_root.join("personal_todo.md");
    std::fs::write(&user_untracked, "do not delete me").expect("write user untracked");

    driver
        .restore_checkpoint(&inplace_handle, &cp_inplace.ref_token)
        .expect("restore inplace checkpoint");

    // Tracked file restored, user untracked file 100% preserved!
    assert_eq!(
        std::fs::read_to_string(repo_root.join("shared.txt")).unwrap(),
        "base-line\n"
    );
    assert_eq!(
        std::fs::read_to_string(&user_untracked)
            .expect("InPlace restore_checkpoint must NOT delete user untracked files"),
        "do not delete me"
    );

    let _ = std::fs::remove_file(&user_untracked);

    // 2. Isolated Sandbox worktree handle
    let sandbox_handle = driver
        .prepare_sandbox("unit_sb", &repo_root, &IsolationMode::Sandbox, &paths)
        .expect("prepare sandbox");
    assert!(is_managed_isolated_worktree(&sandbox_handle));

    let cp_sb = driver
        .capture_checkpoint(&sandbox_handle, 1)
        .expect("capture sandbox checkpoint");

    let sandbox_temp = sandbox_handle.sandbox_path.join("agent_scratch.tmp");
    std::fs::write(&sandbox_temp, "scratch").expect("write sandbox scratch");
    driver
        .restore_checkpoint(&sandbox_handle, &cp_sb.ref_token)
        .expect("restore sandbox checkpoint");

    assert!(
        !sandbox_temp.exists(),
        "isolated managed sandbox restore should still clean sandbox scratch files"
    );

    // 3. Spoofed handle claiming IsolationMode::Sandbox but pointing at repo_root must NOT clean
    let mut meta = Map::new();
    meta.insert(
        "repo_root".to_string(),
        Value::String(repo_root.to_string_lossy().into_owned()),
    );
    let spoofed = SandboxHandle {
        driver_id: "git_worktree".to_string(),
        unit_id: "spoof".to_string(),
        isolation: IsolationMode::Sandbox,
        target_cwd: repo_root.clone(),
        sandbox_path: repo_root.clone(),
        meta,
    };
    assert!(!is_managed_isolated_worktree(&spoofed));
}
