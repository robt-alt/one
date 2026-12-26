use super::*;

#[test]
fn additive_guardrail_never_clobbers_populated_dir_or_existing_subdir() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    // 1. Brand-new empty folder with no requested subdir -> writes directly inside it.
    assert_eq!(
        resolve_safe_additive_subdir(root, "travel-plan", "wo_1", 1_700_000_000.0, ""),
        None
    );

    // Populate root + an existing `src/` directory.
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();

    // 2. Omitting subdir on populated root -> isolates into `one-outputs/...`.
    let auto_sub =
        resolve_safe_additive_subdir(root, "quarterly-report", "wo_2", 1_700_000_000.0, "")
            .expect("must isolate populated root");
    assert!(auto_sub.starts_with("one-outputs/"));

    // 3. Requesting existing non-empty `src` -> blocked & redirected to `one-outputs/...`.
    let bypass_attempt =
        resolve_safe_additive_subdir(root, "sneaky", "wo_3", 1_700_000_000.0, "src")
            .expect("must redirect populated subdir");
    assert!(bypass_attempt.starts_with("one-outputs/"));

    // 4. Requesting a brand-new subdir `penpot-proto` -> honored directly!
    let clean_sub = resolve_safe_additive_subdir(
        root,
        "penpot",
        "wo_4",
        1_700_000_000.0,
        "penpot-proto",
    );
    assert_eq!(clean_sub.as_deref(), Some("penpot-proto"));
}

#[test]
fn direct_action_driver_creates_subdir_captures_files_and_preserves_on_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let mut meta = Map::new();
    meta.insert("effect_level".into(), json!("additive"));
    meta.insert("direct_subdir".into(), json!("reports/q4"));

    let handle = DirectActionDriver
        .prepare_direct("wu_1", tmp.path(), &IsolationMode::InPlace, Some(&meta))
        .unwrap();
    assert_eq!(handle.driver_id, "direct_action");
    assert_eq!(handle.sandbox_path, tmp.path().join("reports/q4"));
    assert!(handle.sandbox_path.is_dir());

    std::fs::write(handle.sandbox_path.join("summary.md"), "# Q4 Summary").unwrap();
    let cap = DirectActionDriver.capture_checkpoint(&handle, 1).unwrap();
    assert_eq!(cap.artifacts.len(), 1);
    assert_eq!(cap.artifacts[0].relative_path, "summary.md");
    assert_eq!(cap.artifacts[0].change_kind, "added");

    let preview = DirectActionDriver
        .read_artifact_preview(&handle, "summary.md", "", "a1")
        .unwrap();
    assert!(preview.text_content.contains("Q4 Summary"));

    // Cleanup MUST preserve the user's created deliverable!
    DirectActionDriver.cleanup_sandbox(&handle).unwrap();
    assert!(handle.sandbox_path.join("summary.md").is_file());
}

#[test]
fn direct_action_driver_supports_empty_cwd_for_pure_external_mcp_actions() {
    let handle = DirectActionDriver
        .prepare_direct("wu_mcp", Path::new(""), &IsolationMode::InPlace, None)
        .unwrap();
    assert!(handle.sandbox_path.as_os_str().is_empty());
    let cap = DirectActionDriver.capture_checkpoint(&handle, 1).unwrap();
    assert_eq!(cap.ref_token, "a1");
    assert!(cap.artifacts.is_empty());
}
