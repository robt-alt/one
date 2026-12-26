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
