use super::*;
use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

#[test]
fn mcp_search_room_history_and_fetch_message_range_are_room_isolated() {
    let dir = std::env::temp_dir().join(format!("one-mcp-hist-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let msg_repo = MessageRepo::new(db.clone());

    let r1 = room_repo
        .create(&NewRoomRecord {
            name: "Room 1".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();
    let r2 = room_repo
        .create(&NewRoomRecord {
            name: "Room 2".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();

    let m1 = msg_repo
        .add(&r1.id, "user", "user", "老大", "确认采用 FSRS 遗忘衰减模型", &[], &[], &Map::new(), None)
        .unwrap();
    let m2 = msg_repo
        .add(&r1.id, "agent", "arch", "架构师", "收到，配合 RRF 融合和 MMR 去重", &[], &[], &Map::new(), None)
        .unwrap();
    let m_other = msg_repo
        .add(&r2.id, "user", "user", "老大", "绝密：FSRS 跨群隔离校验", &[], &[], &Map::new(), None)
        .unwrap();

    let group = KnowledgeToolGroup::new(db.clone());
    let scope = McpTurnScope {
        room_id: r1.id.clone(),
        allow_room_topics: true,
        ..Default::default()
    };
    let mut effects = McpTurnEffects::default();

    // 1. Search hits only Room 1, never leaks Room 2
    let mut search_args = Map::new();
    search_args.insert("query".to_string(), json!("FSRS"));
    let search_out = group
        .call_tool("search_room_history", &search_args, &scope, &mut effects)
        .expect("tool exists")
        .expect("search succeeds");
    assert!(search_out.contains(&format!("#{}", m1.id)));
    assert!(!search_out.contains("绝密"));

    // 2. Range fetch returns Room 1 messages cleanly and blocks Room 2 IDs
    let mut range_args = Map::new();
    range_args.insert("start_msg_id".to_string(), json!(m1.id));
    range_args.insert("end_msg_id".to_string(), json!(m_other.id));
    let range_out = group
        .call_tool("fetch_message_range", &range_args, &scope, &mut effects)
        .expect("tool exists")
        .expect("range succeeds");
    assert!(range_out.contains(&format!("#{}", m1.id)));
    assert!(range_out.contains(&format!("#{}", m2.id)));
    assert!(!range_out.contains("绝密"));

    // 3. list_journals & read_journal are strictly isolated to scope.room_id and bump access_count
    let jrn_repo = JournalRepo::new(db.clone());
    let j1 = jrn_repo
        .create(&crate::infra::sqlite::journal_repo::NewJournalRecord {
            room_id: r1.id.clone(),
            agent_id: "arch".to_string(),
            agent_name: "架构师".to_string(),
            role_key: "planning".to_string(),
            kind: "stage".to_string(),
            period_key: "2026-12-23".to_string(),
            start_msg_id: m1.id,
            end_msg_id: m2.id,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: "敲定 FSRS 与 RRF 方案".to_string(),
            responsibilities: "架构设计".to_string(),
            deliverables: vec!["Doc #1".to_string()],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_fork".to_string(),
            author_agent_name: "架构师".to_string(),
        })
        .unwrap();
    let j_other = jrn_repo
        .create(&crate::infra::sqlite::journal_repo::NewJournalRecord {
            room_id: r2.id.clone(),
            agent_id: "arch".to_string(),
            agent_name: "架构师".to_string(),
            role_key: "planning".to_string(),
            kind: "stage".to_string(),
            period_key: "2026-12-23".to_string(),
            start_msg_id: m_other.id,
            end_msg_id: m_other.id,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 0,
            summary: "绝密跨群阶段报告".to_string(),
            responsibilities: String::new(),
            deliverables: vec![],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_fork".to_string(),
            author_agent_name: "架构师".to_string(),
        })
        .unwrap();

    let list_out = group
        .call_tool("list_journals", &Map::new(), &scope, &mut effects)
        .expect("tool exists")
        .expect("list succeeds");
    assert!(list_out.contains(&j1.id));
    assert!(!list_out.contains(&j_other.id));

    let mut read_args = Map::new();
    read_args.insert("journal_id".to_string(), json!(j1.id));
    let read_out = group
        .call_tool("read_journal", &read_args, &scope, &mut effects)
        .expect("tool exists")
        .expect("read succeeds");
    assert!(read_out.contains("敲定 FSRS 与 RRF 方案"));
    assert_eq!(jrn_repo.get(&j1.id).unwrap().unwrap().access_count, 1);

    let mut read_other = Map::new();
    read_other.insert("journal_id".to_string(), json!(j_other.id));
    assert!(group
        .call_tool("read_journal", &read_other, &scope, &mut effects)
        .expect("tool exists")
        .is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_doc_revisions_and_versioned_diff_reads_work_and_isolate_roots() {
    use crate::domain::project_doc::{CreateProjectDocInput, UpdateProjectDocInput};
    use std::collections::HashMap;

    let dir = std::env::temp_dir().join(format!(
        "one-mcp-project-doc-diff-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let pdoc_repo = ProjectDocRepo::new(db.clone());

    let pad_a = "## 1. 总体架构\n".to_string()
        + &"本节描述不变的核心分层与模块职责说明，保证 diff 足够紧凑。\n".repeat(12);
    let pad_b = "## 3. 部署规范\n".to_string()
        + &"本节描述跨平台打包发布与回滚要求，保持稳定。\n".repeat(12);
    let v1_body = format!("{pad_a}\n## 2. 鉴权规则\n- 旧规则：静态 token\n\n{pad_b}");
    let v2_body = format!("{pad_a}\n## 2. 鉴权规则\n- 新规则：短期 JWT + 轮换刷新\n\n{pad_b}");

    let doc = pdoc_repo
        .create(
            "ws_root_a",
            "ws_root_a",
            "Project A",
            &CreateProjectDocInput {
                workspace_id: "ws_root_a".into(),
                parent_id: None,
                node_type: "doc".into(),
                title: "系统架构规范".into(),
                category: "design".into(),
                summary: "初版规范".into(),
                content: v1_body,
                source_room_id: String::new(),
                source_room_name: String::new(),
                source_msg_id: None,
                author_name: "方案专家".into(),
            },
        )
        .unwrap();
    let doc_v2 = pdoc_repo
        .update(
            doc.id,
            &UpdateProjectDocInput {
                summary: Some("升级鉴权".into()),
                content: Some(v2_body.clone()),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(doc_v2.version, 2);

    // Revision isolation across root workspaces
    assert!(pdoc_repo.get_revision_in_root("ws_root_a", doc.id, 1).unwrap().is_some());
    assert!(pdoc_repo.get_revision_in_root("ws_root_a", doc.id, 2).unwrap().is_some());
    assert!(pdoc_repo.get_revision_in_root("ws_root_b", doc.id, 1).unwrap().is_none());

    let group = KnowledgeToolGroup::new(db.clone());
    let mut read_versions = HashMap::new();
    read_versions.insert(doc.id, 1);
    let scope = McpTurnScope {
        room_id: "rm_1".into(),
        root_workspace_id: "ws_root_a".into(),
        allow_project_docs: true,
        read_project_doc_versions: read_versions,
        ..Default::default()
    };

    // list_project_docs exposes outdated read_status plus char_count and section_count
    let mut effects = McpTurnEffects::default();
    let list_raw = group
        .call_tool("list_project_docs", &Map::new(), &scope, &mut effects)
        .unwrap()
        .unwrap();
    let list_json: Value = serde_json::from_str(&list_raw).unwrap();
    assert_eq!(list_json["docs"][0]["read_status"], "outdated");
    assert_eq!(list_json["docs"][0]["your_read_version"], 1);
    assert_eq!(list_json["docs"][0]["section_count"], 3);
    assert!(list_json["docs"][0]["char_count"].as_u64().unwrap() > 400);

    // Outline and targeted section reads work without mutating full-doc read tracking
    let mut outline_args = Map::new();
    outline_args.insert("doc_ids".into(), json!([doc.id]));
    outline_args.insert("mode".into(), json!("outline"));
    let outline_out = group
        .call_tool("read_project_doc", &outline_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(outline_out.contains("## 2. 鉴权规则"), "outline_out={outline_out}");
    assert!(effects.fetched_docs.is_empty());

    let mut sec_args = Map::new();
    sec_args.insert("doc_ids".into(), json!([doc.id]));
    sec_args.insert("sections".into(), json!(["鉴权规则"]));
    let sec_out = group
        .call_tool("read_project_doc", &sec_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(sec_out.contains("短期 JWT + 轮换刷新"), "sec_out={sec_out}");
    assert!(!sec_out.contains("跨平台打包发布"), "sec_out={sec_out}");
    assert!(effects.fetched_docs.is_empty());

    // read_project_doc returns compact v1 -> v2 diff
    let mut read_args = Map::new();
    read_args.insert("doc_ids".into(), json!([doc.id]));
    let diff_out = group
        .call_tool("read_project_doc", &read_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(diff_out.contains("Diff v1 → v2"), "diff_out={diff_out}");
    assert!(diff_out.contains("## 2. 鉴权规则"), "diff_out={diff_out}");
    assert!(diff_out.contains("短期 JWT + 轮换刷新"), "diff_out={diff_out}");
    assert!(diff_out.chars().count() < v2_body.chars().count() / 2);

    // Same turn list_project_docs now reports read_latest at v2
    let list_raw2 = group
        .call_tool("list_project_docs", &Map::new(), &scope, &mut effects)
        .unwrap()
        .unwrap();
    let list_json2: Value = serde_json::from_str(&list_raw2).unwrap();
    assert_eq!(list_json2["docs"][0]["read_status"], "read_latest");
    assert_eq!(list_json2["docs"][0]["your_read_version"], 2);

    // Explicit mode="full" returns complete text
    let mut full_args = read_args;
    full_args.insert("mode".into(), json!("full"));
    let full_out = group
        .call_tool("read_project_doc", &full_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(full_out.contains("本节描述不变的核心分层"));

    let _ = std::fs::remove_dir_all(&dir);
}
