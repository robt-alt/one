use super::*;
use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

struct TestNoopEventBus;
impl EventBus for TestNoopEventBus {
    fn emit(&self, _event: DomainEvent) {}
}

#[test]
fn room_doc_mcp_tools_create_read_update_and_enforce_room_isolation() {
    let dir =
        std::env::temp_dir().join(format!("one-mcp-room-doc-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());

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

    let group = RoomDocToolGroup::new(db.clone(), Arc::new(TestNoopEventBus));
    let disabled_scope = McpTurnScope {
        room_id: r1.id.clone(),
        allow_room_docs: false,
        ..Default::default()
    };
    assert!(group.list_tools(&disabled_scope).is_empty());

    let scope1 = McpTurnScope {
        room_id: r1.id.clone(),
        agent_id: "ag_arch".to_string(),
        agent_name: "方案专家".to_string(),
        is_group_chat: true,
        allow_room_docs: true,
        ..Default::default()
    };
    assert_eq!(group.list_tools(&scope1).len(), 3);

    // 1. Create v1 in Room 1
    let mut effects = McpTurnEffects::default();
    let mut create_args = Map::new();
    create_args.insert("title".to_string(), json!("接口加解密方案"));
    create_args.insert("category".to_string(), json!("design"));
    create_args.insert("summary".to_string(), json!("AES-GCM + KMS 密钥轮换"));
    create_args.insert("content".to_string(), json!("# 方案\n第一版正文"));
    let create_out = group
        .call_tool("write_room_doc", &create_args, &scope1, &mut effects)
        .expect("tool exists")
        .expect("create succeeds");
    assert!(create_out.contains("v1"));
    assert_eq!(effects.written_room_docs.len(), 1);
    let doc_id = effects.written_room_docs[0].id;
    assert_eq!(effects.written_room_docs[0].action, "created");

    // 2. List and Read in Room 1
    let list_out = group
        .call_tool("list_room_docs", &Map::new(), &scope1, &mut effects)
        .unwrap()
        .unwrap();
    assert!(list_out.contains("接口加解密方案"));

    let mut read_args = Map::new();
    read_args.insert("doc_ids".to_string(), json!([doc_id]));
    let read_out = group
        .call_tool("read_room_doc", &read_args, &scope1, &mut effects)
        .unwrap()
        .unwrap();
    assert!(read_out.contains("第一版正文"));
    assert_eq!(effects.fetched_room_docs.len(), 1);

    // 3. Revise in-place to v2 in Room 1
    let mut effects2 = McpTurnEffects::default();
    let mut update_args = Map::new();
    update_args.insert("doc_id".to_string(), json!(doc_id));
    update_args.insert("content".to_string(), json!("# 方案\n第二版补充防重放"));
    let update_out = group
        .call_tool("write_room_doc", &update_args, &scope1, &mut effects2)
        .unwrap()
        .unwrap();
    assert!(update_out.contains("v2"));
    assert_eq!(effects2.written_room_docs[0].version, 2);
    assert_eq!(effects2.written_room_docs[0].action, "updated");

    // 4. Room 2 cannot list, read, or update Room 1's document
    let scope2 = McpTurnScope {
        room_id: r2.id.clone(),
        agent_id: "ag_other".to_string(),
        agent_name: "他群成员".to_string(),
        is_group_chat: true,
        allow_room_docs: true,
        ..Default::default()
    };
    let mut effects_other = McpTurnEffects::default();
    let list_other = group
        .call_tool("list_room_docs", &Map::new(), &scope2, &mut effects_other)
        .unwrap()
        .unwrap();
    assert!(!list_other.contains("接口加解密方案"));

    let read_other = group
        .call_tool("read_room_doc", &read_args, &scope2, &mut effects_other)
        .unwrap()
        .unwrap();
    assert!(read_other.contains("Not found in the current room"));
    assert!(effects_other.fetched_room_docs.is_empty());

    let write_other = group
        .call_tool("write_room_doc", &update_args, &scope2, &mut effects_other)
        .unwrap();
    assert!(write_other.is_err());

    // 5. Creating a review report after reading a single room doc auto-links `parent_doc_id`
    let mut review_effects = McpTurnEffects::default();
    review_effects.push_fetched_room_doc(doc_id, "接口加解密方案".to_string(), 2);
    let mut review_args = Map::new();
    review_args.insert("title".to_string(), json!("评审报告：接口加解密方案"));
    review_args.insert("category".to_string(), json!("note"));
    review_args.insert("content".to_string(), json!("# 评审结论\n通过。"));
    let review_out = group
        .call_tool("write_room_doc", &review_args, &scope1, &mut review_effects)
        .unwrap()
        .unwrap();
    assert!(review_out.contains(&format!("Room Doc #{doc_id}")));
    let review_id = review_effects.written_room_docs[0].id;
    let saved_review = RoomDocRepo::new(db.clone())
        .get_in_room(&r1.id, review_id)
        .unwrap()
        .unwrap();
    assert_eq!(saved_review.parent_doc_id, Some(doc_id));
    assert_eq!(saved_review.relation, "review");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_room_docs_exposes_per_session_read_status_and_same_turn_reads_or_writes() {
    use std::collections::HashMap;

    let dir = std::env::temp_dir().join(format!(
        "one-mcp-room-doc-read-status-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let rdoc_repo = RoomDocRepo::new(db.clone());

    let room = room_repo
        .create(&NewRoomRecord {
            name: "核心产品群".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();

    let doc_cached = rdoc_repo
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "已读最新规格".into(),
                category: "design".into(),
                summary: "v1".into(),
                content: "# Cached".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let doc_stale = rdoc_repo
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "已升版契约".into(),
                category: "contract".into(),
                summary: "v1".into(),
                content: "# Stale v1".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let doc_stale = rdoc_repo
        .update(
            &room.id,
            doc_stale.id,
            &UpdateRoomDocInput {
                content: Some("# Stale v2".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    let doc_unread = rdoc_repo
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "未读新文档".into(),
                category: "note".into(),
                summary: "v1".into(),
                content: "# Unread".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let mut read_versions = HashMap::new();
    read_versions.insert(doc_cached.id, 1);
    read_versions.insert(doc_stale.id, 1);

    let group = RoomDocToolGroup::new(db.clone(), Arc::new(TestNoopEventBus));
    let scope = McpTurnScope {
        room_id: room.id.clone(),
        agent_id: "ag_design".into(),
        agent_name: "设计师cc".into(),
        is_group_chat: true,
        allow_room_docs: true,
        read_room_doc_versions: read_versions,
        ..Default::default()
    };

    let mut effects = McpTurnEffects::default();
    let raw = group
        .call_tool("list_room_docs", &Map::new(), &scope, &mut effects)
        .unwrap()
        .unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    let docs = parsed["docs"].as_array().unwrap();
    let find_doc = |id: i64| docs.iter().find(|d| d["id"].as_i64() == Some(id)).unwrap();

    assert_eq!(find_doc(doc_cached.id)["read_status"], "read_latest");
    assert_eq!(find_doc(doc_cached.id)["your_read_version"], 1);

    assert_eq!(find_doc(doc_stale.id)["read_status"], "outdated");
    assert_eq!(find_doc(doc_stale.id)["your_read_version"], 1);
    assert_eq!(find_doc(doc_stale.id)["version"], 2);

    assert_eq!(find_doc(doc_unread.id)["read_status"], "unread");
    assert!(find_doc(doc_unread.id).get("your_read_version").is_none());

    // Reading doc_stale v2 in this turn immediately upgrades its status to read_latest
    let mut read_args = Map::new();
    read_args.insert("doc_ids".into(), json!([doc_stale.id]));
    group
        .call_tool("read_room_doc", &read_args, &scope, &mut effects)
        .unwrap()
        .unwrap();

    // Authoring a brand-new doc in this turn immediately marks it read_latest
    let mut write_args = Map::new();
    write_args.insert("title".into(), json!("本轮新建草案"));
    write_args.insert("content".into(), json!("# Draft"));
    group
        .call_tool("write_room_doc", &write_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    let new_doc_id = effects.written_room_docs[0].id;

    let raw2 = group
        .call_tool("list_room_docs", &Map::new(), &scope, &mut effects)
        .unwrap()
        .unwrap();
    let parsed2: Value = serde_json::from_str(&raw2).unwrap();
    let docs2 = parsed2["docs"].as_array().unwrap();
    let find_doc2 = |id: i64| docs2.iter().find(|d| d["id"].as_i64() == Some(id)).unwrap();

    assert_eq!(find_doc2(doc_stale.id)["read_status"], "read_latest");
    assert_eq!(find_doc2(doc_stale.id)["your_read_version"], 2);
    assert_eq!(find_doc2(new_doc_id)["read_status"], "read_latest");
    assert_eq!(find_doc2(new_doc_id)["your_read_version"], 1);

    let _ = std::fs::remove_dir_all(&dir);
}
