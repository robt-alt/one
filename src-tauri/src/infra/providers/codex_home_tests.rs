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

#[test]
fn scoped_codex_home_isolates_parallel_sessions_blocks_cross_space_keychain_and_resolves_usage() {
    use crate::infra::providers::usage_collector::collect_local_session_usage_with_scope;

    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("user_codex");
    let runtime = tmp.path().join("one_runtime");
    std::fs::create_dir_all(base.join("sessions/2026/12/31")).unwrap();
    std::fs::write(base.join("config.toml"), "model = \"gpt-5\"\n").unwrap();

    // 1. Keychain-only auth (no OPENAI_API_KEY / auth.json) on non-default space MUST NOT leak ~/.codex.
    let has_host_key = std::env::var("OPENAI_API_KEY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    if !has_host_key {
        let sp_b_no_auth =
            prepare_scoped_codex_home(&runtime, &base, "space_b", "slot_1", &[], &[], true);
        assert!(
            matches!(sp_b_no_auth, CodexIsolationOutcome::NeedsIsolatedLogin { .. }),
            "non-default space without portable auth must require isolated login, got {sp_b_no_auth:?}"
        );
        // Once space_b has its own isolated auth.json inside its scoped dir, it activates cleanly.
        let (iso_b_dir, _) = scoped_codex_home_dir(&runtime, "space_b", "slot_1");
        std::fs::create_dir_all(&iso_b_dir).unwrap();
        std::fs::write(iso_b_dir.join("auth.json"), r#"{"token":"isolated_b"}"#).unwrap();
        let sp_b_with_own =
            prepare_scoped_codex_home(&runtime, &base, "space_b", "slot_1", &[], &[], true);
        assert!(matches!(
            sp_b_with_own,
            CodexIsolationOutcome::Isolated { .. }
        ));
    }

    // 2. Parallel sessions under portable auth get distinct opaque CODEX_HOME directories.
    let portable_env = vec![("OPENAI_API_KEY".to_string(), "sk-test-123".to_string())];
    let dir_s1 = match prepare_scoped_codex_home(
        &runtime,
        &base,
        DEFAULT_SPACE_ID,
        "slot:chat:r1:a1",
        &portable_env,
        &[],
        true,
    ) {
        CodexIsolationOutcome::Isolated { dir, .. } => dir,
        other => panic!("expected Isolated for s1, got {other:?}"),
    };
    let dir_s2 = match prepare_scoped_codex_home(
        &runtime,
        &base,
        DEFAULT_SPACE_ID,
        "slot:chat:r2:a1",
        &portable_env,
        &[],
        true,
    ) {
        CodexIsolationOutcome::Isolated { dir, .. } => dir,
        other => panic!("expected Isolated for s2, got {other:?}"),
    };
    assert_ne!(
        dir_s1, dir_s2,
        "parallel Codex sessions must use distinct CODEX_HOME directories"
    );

    // 3. Usage collector discovers rollout telemetry inside scoped CODEX_HOME via shared resolver.
    let sid = "01a2a3ec-a848-75c1-9c6a-7358ba82e999";
    let rollout_dir = dir_s2.join("sessions/2026/12/31");
    std::fs::create_dir_all(&rollout_dir).unwrap();
    std::fs::write(
        rollout_dir.join(format!("rollout-2026-12-31T10-00-00-{sid}.jsonl")),
        concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"01a2a3ec-a848-75c1-9c6a-7358ba82e999\"}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":500,\"cached_input_tokens\":200,\"output_tokens\":120,\"reasoning_output_tokens\":20},\"last_token_usage\":{\"input_tokens\":500,\"cached_input_tokens\":200,\"output_tokens\":120,\"reasoning_output_tokens\":20},\"model_context_window\":128000}}}\n"
        ),
    )
    .unwrap();
    let usage = collect_local_session_usage_with_scope("codex", sid, Some(&runtime), None)
        .expect("usage_collector must find rollout inside scoped codex_homes");
    assert_eq!(usage.output_tokens, 120);
    assert_eq!(usage.cache_read_tokens, 200);
}
