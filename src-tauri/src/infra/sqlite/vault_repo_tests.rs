use super::*;

#[test]
fn project_scope_isolation_pending_exclusion_and_review_transitions_work() {
    let dir = std::env::temp_dir().join(format!("one-vault-repo-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let repo = VaultRepo::new(db);

    let ev = MemoryEvidenceRef {
        room_id: "rm_1".to_string(),
        room_name: "核心研发群".to_string(),
        msg_id: Some(42),
        work_order_id: None,
        snippet: "FTS5 不允许加表别名".to_string(),
        recorded_at: now_epoch(),
    };
    let pending = repo
        .create_pending_candidate(
            "ws_proj_a",
            "FTS5 禁止别名",
            "trigram 虚拟表查询禁止使用表别名。",
            "critique",
            &["sqlite".to_string()],
            &ev,
        )
        .unwrap();
    assert_eq!(pending.status, "pending");
    assert_eq!(pending.scope, "project");
    assert_eq!(pending.evidence_count, 1);

    // Pending memory MUST NOT be injected into any prompt before approval!
    assert!(repo.list_applicable_memories("ag_1", "ws_proj_a").unwrap().is_empty());

    // Reinforcing evidence bumps count & stores second reference
    let ev2 = MemoryEvidenceRef {
        room_id: "rm_2".to_string(),
        room_name: "检索专项群".to_string(),
        msg_id: Some(88),
        work_order_id: None,
        snippet: "再次确认 trigram 不能用别名".to_string(),
        recorded_at: now_epoch(),
    };
    let reinforced = repo.reinforce_evidence(&pending.id, &ev2).unwrap().unwrap();
    assert_eq!(reinforced.evidence_count, 2);
    assert_eq!(reinforced.evidence_refs.len(), 2);

    // Approve into Project A -> visible ONLY in Project A, NOT in Project B!
    let approved_proj = repo
        .review_memory(&pending.id, "approve_project", Some("ws_proj_a"))
        .unwrap()
        .unwrap();
    assert_eq!(approved_proj.status, "approved");
    assert_eq!(approved_proj.scope, "project");
    assert_eq!(repo.list_applicable_memories("ag_1", "ws_proj_a").unwrap().len(), 1);
    assert!(repo.list_applicable_memories("ag_1", "ws_proj_b").unwrap().is_empty());

    // Promote Project A -> Global -> now visible in BOTH Project A and Project B!
    let promoted = repo
        .review_memory(&pending.id, "approve_global", None)
        .unwrap()
        .unwrap();
    assert_eq!(promoted.scope, "global");
    assert_eq!(repo.list_applicable_memories("ag_1", "ws_proj_a").unwrap().len(), 1);
    assert_eq!(repo.list_applicable_memories("ag_1", "ws_proj_b").unwrap().len(), 1);

    // Dismiss -> hidden from UI list and excluded from applicable memories, but kept in dedup pool!
    let dismissed = repo.review_memory(&pending.id, "dismiss", None).unwrap().unwrap();
    assert_eq!(dismissed.status, "dismissed");
    assert!(!dismissed.enabled);
    assert!(repo.list_applicable_memories("ag_1", "ws_proj_a").unwrap().is_empty());
    assert!(repo.list_memories(None, None, false).unwrap().is_empty());
    assert_eq!(repo.list_dedup_pool("ws_proj_a").unwrap().len(), 1);

    // Deleting a root workspace migrates its project memories to fallback default workspace (zero orphans)
    let ws_repo = crate::infra::sqlite::workspace_repo::WorkspaceRepo::new(repo.db.clone());
    let def_ws = ws_repo
        .ensure_default_in_space(crate::domain::space::DEFAULT_SPACE_ID, "")
        .unwrap();
    let custom_ws = ws_repo
        .create_in_space(
            crate::domain::space::DEFAULT_SPACE_ID,
            &crate::domain::workspace::CreateWorkspaceInput {
                name: "Temp Project".to_string(),
                cwd: String::new(),
                description: String::new(),
                parent_id: String::new(),
                setup_cmd: String::new(),
                verify_cmd: String::new(),
            },
            "",
        )
        .unwrap();
    let proj_mem = repo
        .create_memory(&CreateMemoryInput {
            title: "项目规范".to_string(),
            content: "保持单向依赖".to_string(),
            scope: "project".to_string(),
            agent_id: None,
            root_workspace_id: custom_ws.id.clone(),
            status: Some("approved".to_string()),
            source_kind: Some("manual".to_string()),
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
        })
        .unwrap();
    assert!(ws_repo.delete(&custom_ws.id, &def_ws.id).unwrap());
    let migrated = repo.get_memory(&proj_mem.id).unwrap().unwrap();
    assert_eq!(migrated.root_workspace_id, def_ws.id);

    let _ = std::fs::remove_dir_all(&dir);
}
