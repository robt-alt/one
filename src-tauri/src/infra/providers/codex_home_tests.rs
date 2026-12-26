use super::*;

#[test]
fn isolated_codex_home_mirrors_shared_config_and_migrates_fork_lineage_without_linking_sessions(
) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("user_codex");
    let runtime = tmp.path().join("one_runtime");
    std::fs::create_dir_all(base.join("skills")).unwrap();
    std::fs::create_dir_all(base.join("sessions/2026/12/24")).unwrap();
    std::fs::create_dir_all(base.join("thread-writer-locks")).unwrap();
    std::fs::write(
        base.join("config.toml"),
        "model_provider = \"custom\"\nmodel = \"gpt-5\"\n",
    )
    .unwrap();
    std::fs::write(base.join("skills/demo.txt"), "skill").unwrap();

    let parent_sid = "01a2a3ea-6abb-7a91-be00-65c9058d263c";
    let child_sid = "01a2a3ec-a848-75c1-9c6a-7358ba82e881";
    let parent_rel = format!("sessions/2026/12/24/rollout-2026-12-24T01-19-38-{parent_sid}.jsonl");
    let child_rel = format!("sessions/2026/12/24/rollout-2026-12-24T01-22-05-{child_sid}.jsonl");
    std::fs::write(
        base.join(&parent_rel),
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{parent_sid}\",\"forked_from_id\":null}}}}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        base.join(&child_rel),
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{child_sid}\",\"forked_from_id\":\"{parent_sid}\"}}}}\n"
        ),
    )
    .unwrap();

    // Explicit user override disables automatic isolation
    let explicit = vec![("CODEX_HOME".to_string(), "/custom/codex".to_string())];
    assert!(prepare_isolated_codex_home(&runtime, &base, &explicit, &[child_sid]).is_none());

    // Portable config auth activates isolated CODEX_HOME and migrates full fork lineage
    let iso = prepare_isolated_codex_home(&runtime, &base, &[], &[child_sid])
        .expect("should prepare isolated codex_home");
    assert_eq!(iso, runtime.join("codex_home"));
    assert!(iso.join("config.toml").exists());
    assert!(iso.join(&child_rel).is_file());
    assert!(iso.join(&parent_rel).is_file());
    // Must NEVER link user's sessions dir or thread-writer-locks into isolated home
    assert!(!iso
        .join("sessions")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(!iso.join("thread-writer-locks").exists());
}

#[test]
fn non_portable_keychain_only_codex_home_stays_unisolated() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("keychain_only_codex");
    let runtime = tmp.path().join("one_runtime");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("config.toml"), "model = \"gpt-5\"\n").unwrap();

    // Only verify when the host test environment doesn't export OPENAI_API_KEY
    if std::env::var("OPENAI_API_KEY")
        .ok()
        .map(|v| v.trim().is_empty())
        .unwrap_or(true)
    {
        assert!(!has_portable_codex_auth(&base, &[]));
        assert!(prepare_isolated_codex_home(&runtime, &base, &[], &[]).is_none());
    }
}
