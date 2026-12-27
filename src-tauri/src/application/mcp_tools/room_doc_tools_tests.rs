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

    // 2. List and Read in Room 1 (use a fresh unread reader to verify full v1 content)
    let list_out = group
        .call_tool("list_room_docs", &Map::new(), &scope1, &mut effects)
        .unwrap()
        .unwrap();
    assert!(list_out.contains("接口加解密方案"));

    let mut read_args = Map::new();
    read_args.insert("doc_ids".to_string(), json!([doc_id]));
    let mut reader_effects = McpTurnEffects::default();
    let read_out = group
        .call_tool("read_room_doc", &read_args, &scope1, &mut reader_effects)
        .unwrap()
        .unwrap();
    assert!(read_out.contains("第一版正文"));
    assert_eq!(reader_effects.fetched_room_docs.len(), 1);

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

#[test]
fn read_room_doc_returns_full_for_unread_and_version_diff_for_previously_read_docs() {
    use std::collections::HashMap;

    let dir = std::env::temp_dir().join(format!(
        "one-mcp-room-doc-version-diff-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let rdoc_repo = RoomDocRepo::new(db.clone());

    let r1 = room_repo
        .create(&NewRoomRecord {
            name: "核心产品群".into(),
            kind: "group".into(),
            workspace_id: "ws_default".into(),
            ..Default::default()
        })
        .unwrap();
    let r2 = room_repo
        .create(&NewRoomRecord {
            name: "他群".into(),
            kind: "group".into(),
            workspace_id: "ws_default".into(),
            ..Default::default()
        })
        .unwrap();

    let head = "## 1. 架构总览\n".to_string()
        + &"本段为固定架构基线说明，用于验证增量 diff 不会重复传输未修改段落。\n".repeat(12);
    let tail = "## 3. 兼容边界\n".to_string()
        + &"本段为固定兼容约束，升级版本期间保持完全一致。\n".repeat(12);
    let v1_content = format!("{head}\n## 2. 接口鉴权\n- 旧策略：明文 token\n\n{tail}");
    let v2_content = format!("{head}\n## 2. 接口鉴权\n- 新策略：Ed25519 签名 + 5 分钟防重放窗口\n\n{tail}");
    let v3_content = format!("{head}\n## 2. 接口鉴权\n- 终版策略：Ed25519 签名 + 2 分钟防重放窗口 + 设备绑定\n\n{tail}");

    let doc = rdoc_repo
        .create(
            &r1.id,
            &CreateRoomDocInput {
                title: "接口契约".into(),
                category: "contract".into(),
                summary: "v1 初版".into(),
                content: v1_content.clone(),
                author_agent_id: "ag_arch".into(),
                author_name: "方案专家".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let doc = rdoc_repo
        .update(
            &r1.id,
            doc.id,
            &UpdateRoomDocInput {
                summary: Some("v2 加防重放".into()),
                content: Some(v2_content.clone()),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(doc.version, 2);

    // Revisions are strictly isolated to r1
    assert!(rdoc_repo.get_revision_in_room(&r1.id, doc.id, 1).unwrap().is_some());
    assert!(rdoc_repo.get_revision_in_room(&r1.id, doc.id, 2).unwrap().is_some());
    assert!(rdoc_repo.get_revision_in_room(&r2.id, doc.id, 1).unwrap().is_none());
    assert_eq!(rdoc_repo.list_revisions_in_room(&r1.id, doc.id, 10).unwrap().len(), 2);

    let group = RoomDocToolGroup::new(db.clone(), Arc::new(TestNoopEventBus));

    // 1. Unread agent receives full v2 content
    let unread_scope = McpTurnScope {
        room_id: r1.id.clone(),
        agent_id: "ag_new".into(),
        agent_name: "新成员".into(),
        is_group_chat: true,
        allow_room_docs: true,
        ..Default::default()
    };
    let mut read_args = Map::new();
    read_args.insert("doc_ids".into(), json!([doc.id]));
    let mut unread_effects = McpTurnEffects::default();
    let full_out = group
        .call_tool("read_room_doc", &read_args, &unread_scope, &mut unread_effects)
        .unwrap()
        .unwrap();
    assert!(full_out.contains("=== Room Doc #"));
    assert!(full_out.contains("本段为固定架构基线说明"));
    assert!(full_out.contains("Ed25519 签名 + 5 分钟防重放窗口"));

    // 2. Agent who already read v1 receives ONLY a compact v1 -> v2 diff
    let mut read_versions = HashMap::new();
    read_versions.insert(doc.id, 1);
    let cached_scope = McpTurnScope {
        room_id: r1.id.clone(),
        agent_id: "ag_rev".into(),
        agent_name: "审核专家".into(),
        is_group_chat: true,
        allow_room_docs: true,
        read_room_doc_versions: read_versions,
        ..Default::default()
    };
    let mut diff_effects = McpTurnEffects::default();
    let diff_out = group
        .call_tool("read_room_doc", &read_args, &cached_scope, &mut diff_effects)
        .unwrap()
        .unwrap();
    assert!(diff_out.contains("Diff v1 → v2"), "diff_out={diff_out}");
    assert!(diff_out.contains("## 2. 接口鉴权"), "diff_out={diff_out}");
    assert!(diff_out.contains("-- 旧策略：明文 token"), "diff_out={diff_out}");
    assert!(diff_out.contains("+- 新策略：Ed25519 签名 + 5 分钟防重放窗口"), "diff_out={diff_out}");
    assert!(diff_out.chars().count() < v2_content.chars().count() / 2);

    // 3. Re-reading in the same turn (now already at latest v2) returns concise unchanged notice
    let unchanged_out = group
        .call_tool("read_room_doc", &read_args, &cached_scope, &mut diff_effects)
        .unwrap()
        .unwrap();
    assert!(unchanged_out.contains("Unchanged since v2"), "unchanged_out={unchanged_out}");

    // 4. Passing mode="full" forces full content reload even when already at latest v2
    let mut full_args = read_args.clone();
    full_args.insert("mode".into(), json!("full"));
    let forced_out = group
        .call_tool("read_room_doc", &full_args, &cached_scope, &mut diff_effects)
        .unwrap()
        .unwrap();
    assert!(forced_out.contains("本段为固定架构基线说明"));

    // 5. Updating to v3 and calling with explicit `since_version: 1` returns direct v1 -> v3 diff
    let doc_v3 = rdoc_repo
        .update(
            &r1.id,
            doc.id,
            &UpdateRoomDocInput {
                content: Some(v3_content),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(doc_v3.version, 3);
    let mut v1_to_v3_args = read_args.clone();
    v1_to_v3_args.insert("since_version".into(), json!(1));
    let mut v3_effects = McpTurnEffects::default();
    let v1_to_v3_out = group
        .call_tool("read_room_doc", &v1_to_v3_args, &unread_scope, &mut v3_effects)
        .unwrap()
        .unwrap();
    assert!(v1_to_v3_out.contains("Diff v1 → v3"), "v1_to_v3_out={v1_to_v3_out}");
    assert!(v1_to_v3_out.contains("2 分钟防重放窗口 + 设备绑定"), "v1_to_v3_out={v1_to_v3_out}");

    // 6. Deleting the room doc removes its stored revisions cleanly
    assert!(rdoc_repo.delete(&r1.id, doc.id).unwrap());
    assert!(rdoc_repo.list_revisions_in_room(&r1.id, doc.id, 10).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn outline_and_section_reads_stay_targeted_and_do_not_mark_whole_doc_read() {
    let dir = std::env::temp_dir().join(format!(
        "one-mcp-room-doc-outline-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let room_repo = RoomRepo::new(db.clone());
    let rdoc_repo = RoomDocRepo::new(db.clone());

    let room = room_repo
        .create(&NewRoomRecord {
            name: "研发群".into(),
            kind: "group".into(),
            workspace_id: "ws_default".into(),
            ..Default::default()
        })
        .unwrap();

    let md = "## 1. 数据库表\nCREATE TABLE question_cards;\n\n## 2. 四屏交互原型\n卡片流与确认抽屉布局细节。\n\n## 3. 安全边界\nEd25519 防伪校验。";
    let doc = rdoc_repo
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "总规格".into(),
                category: "design".into(),
                summary: "三章合集".into(),
                content: md.into(),
                author_agent_id: "ag_arch".into(),
                author_name: "方案专家".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let group = RoomDocToolGroup::new(db.clone(), Arc::new(TestNoopEventBus));
    let scope = McpTurnScope {
        room_id: room.id.clone(),
        agent_id: "ag_design".into(),
        agent_name: "设计师cc".into(),
        is_group_chat: true,
        allow_room_docs: true,
        ..Default::default()
    };

    // 1. list_room_docs exposes char_count and section_count
    let mut effects = McpTurnEffects::default();
    let list_raw = group
        .call_tool("list_room_docs", &Map::new(), &scope, &mut effects)
        .unwrap()
        .unwrap();
    let list_json: Value = serde_json::from_str(&list_raw).unwrap();
    assert_eq!(list_json["docs"][0]["section_count"], 3);
    assert!(list_json["docs"][0]["char_count"].as_u64().unwrap() > 40);
    assert_eq!(list_json["docs"][0]["read_status"], "unread");

    // 2. mode="outline" returns only headings and does NOT mark whole doc as read
    let mut outline_args = Map::new();
    outline_args.insert("doc_ids".into(), json!([doc.id]));
    outline_args.insert("mode".into(), json!("outline"));
    let outline_out = group
        .call_tool("read_room_doc", &outline_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(outline_out.contains("Outline"), "outline_out={outline_out}");
    assert!(outline_out.contains("S2"), "outline_out={outline_out}");
    assert!(outline_out.contains("四屏交互原型"), "outline_out={outline_out}");
    assert!(!outline_out.contains("CREATE TABLE"), "outline must omit body");
    assert!(effects.fetched_room_docs.is_empty());

    // 3. sections=["S2"] returns ONLY section 2 and STILL does NOT mark whole doc as read
    let mut sec_args = Map::new();
    sec_args.insert("doc_ids".into(), json!([doc.id]));
    sec_args.insert("sections".into(), json!(["S2"]));
    let sec_out = group
        .call_tool("read_room_doc", &sec_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(sec_out.contains("卡片流与确认抽屉布局细节"), "sec_out={sec_out}");
    assert!(!sec_out.contains("CREATE TABLE"), "sec_out={sec_out}");
    assert!(!sec_out.contains("Ed25519"), "sec_out={sec_out}");
    assert!(
        effects.fetched_room_docs.is_empty(),
        "partial section read must NOT mark the whole doc as read"
    );

    // 4. Subsequent full read delivers all chapters and marks read_latest
    let mut full_args = Map::new();
    full_args.insert("doc_ids".into(), json!([doc.id]));
    let full_out = group
        .call_tool("read_room_doc", &full_args, &scope, &mut effects)
        .unwrap()
        .unwrap();
    assert!(full_out.contains("CREATE TABLE"));
    assert!(full_out.contains("Ed25519"));
    assert_eq!(effects.fetched_room_docs.len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}
