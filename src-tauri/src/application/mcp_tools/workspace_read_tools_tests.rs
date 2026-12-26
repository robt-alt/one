use super::*;
use tempfile::TempDir;

#[test]
fn workspace_read_tools_list_search_skip_noise_and_block_escape() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src/features")).unwrap();
    fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join("package.json"), r#"{"name":"one-test"}"#).unwrap();
    fs::write(
        root.join("src/features/ChatView.tsx"),
        "export function ChatView() {\n  return <div>Hello One Workbench</div>;\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() {\n    println!(\"hello workbench\");\n}\n",
    )
    .unwrap();
    fs::write(root.join("node_modules/pkg/index.js"), "Hello One Workbench\n").unwrap();
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(root.join("src/binary.bin"), b"\x00\x01\x02Hello One Workbench\x00").unwrap();

    let group = WorkspaceReadToolGroup::new();
    let mut effects = McpTurnEffects::default();

    // 1. Disabled when workspace_read_root is empty
    let disabled_scope = McpTurnScope::default();
    assert!(group.list_tools(&disabled_scope).is_empty());
    assert!(group
        .call_tool("list_workspace_files", &Map::new(), &disabled_scope, &mut effects)
        .is_none());

    let scope = McpTurnScope {
        workspace_read_root: root.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let specs = group.list_tools(&scope);
    assert_eq!(specs.len(), 2);
    assert!(specs.iter().all(|s| s.annotations.read_only_hint && !s.annotations.destructive_hint));

    // 2. Lists files cleanly while skipping node_modules and .git
    let list_raw = group
        .call_tool("list_workspace_files", &Map::new(), &scope, &mut effects)
        .unwrap()
        .unwrap();
    let list_val: Value = serde_json::from_str(&list_raw).unwrap();
    let entries: Vec<&str> = list_val["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(entries.contains(&"package.json"));
    assert!(entries.contains(&"src/features/ChatView.tsx"));
    assert!(!entries.iter().any(|e| e.contains("node_modules") || e.contains(".git")));

    // 3. Pattern filter (*.rs)
    let mut pat_args = Map::new();
    pat_args.insert("pattern".into(), json!("*.rs"));
    let pat_raw = group
        .call_tool("list_workspace_files", &pat_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    let pat_val: Value = serde_json::from_str(&pat_raw).unwrap();
    assert_eq!(pat_val["entries"], json!(["src/main.rs"]));

    // 4. Text search skips node_modules and binary files, supports file_pattern & regex
    let mut search_args = Map::new();
    search_args.insert("query".into(), json!("Workbench"));
    let search_raw = group
        .call_tool("search_workspace_text", &search_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    let search_val: Value = serde_json::from_str(&search_raw).unwrap();
    let hits: Vec<&str> = search_val["matches"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().any(|h| h.starts_with("src/features/ChatView.tsx:2:")));
    assert!(hits.iter().any(|h| h.starts_with("src/main.rs:2:")));

    let mut regex_args = Map::new();
    regex_args.insert("query".into(), json!(r"fn\s+main\(\)"));
    regex_args.insert("is_regex".into(), json!(true));
    regex_args.insert("file_pattern".into(), json!("*.rs"));
    let regex_raw = group
        .call_tool("search_workspace_text", &regex_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    let regex_val: Value = serde_json::from_str(&regex_raw).unwrap();
    assert_eq!(regex_val["match_count"], json!(1));

    // 5. Blocks path traversal escaping workspace_read_root
    let mut escape_args = Map::new();
    escape_args.insert("path".into(), json!("../../"));
    let escape_err = group
        .call_tool("list_workspace_files", &escape_args, &scope, &mut effects)
        .unwrap()
        .unwrap_err();
    assert!(escape_err.contains("outside"));
}
