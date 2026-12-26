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
