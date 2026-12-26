use super::*;
use crate::domain::agent::CreateAgentInput;
use crate::domain::room_doc::CreateRoomDocInput;
use crate::infra::mcp::McpWrittenRoomDoc;
use crate::infra::sqlite::agent_repo::AgentRepo;
use crate::infra::sqlite::room_repo::NewRoomRecord;

#[test]
fn handoff_mcp_tool_validates_teammates_auto_links_written_docs_and_isolates_rooms() {
    let dir =
        std::env::temp_dir().join(format!("one-mcp-handoff-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let rdoc_repo = RoomDocRepo::new(db.clone());

    let mk_ag = |name: &str, title: &str| {
        agent_repo
            .create(&CreateAgentInput {
                name: name.to_string(),
                provider: "codex".to_string(),
                title: title.to_string(),
                personality: String::new(),
                avatar_emoji: "🤖".to_string(),
                avatar_color: "#2563eb".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".to_string(),
                enabled_skills: vec![],
                node_id: String::new(),
            })
            .unwrap()
    };
    let arch = mk_ag("方案专家", "planning");
    let rev = mk_ag("审核专家", "review");

    let r1 = room_repo
        .create(&NewRoomRecord {
            name: "Room 1".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![arch.id.clone(), rev.id.clone()],
            ..Default::default()
        })
        .unwrap();
    let r2 = room_repo
        .create(&NewRoomRecord {
            name: "Room 2".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![arch.id.clone()],
            ..Default::default()
        })
        .unwrap();

    let other_doc = rdoc_repo
        .create(
            &r2.id,
            &CreateRoomDocInput {
                title: "他群机密文档".to_string(),
                category: "design".to_string(),
                summary: "隔离测试".to_string(),
                content: "# Secret".to_string(),
                ..Default::default()
            },
        )
        .unwrap();

    let group = HandoffToolGroup::new(db.clone());
    let disabled = McpTurnScope {
        room_id: r1.id.clone(),
        is_group_chat: true,
        allow_handoff: false,
        ..Default::default()
    };
    assert!(group.list_tools(&disabled).is_empty());

    let scope = McpTurnScope {
        room_id: r1.id.clone(),
        agent_id: arch.id.clone(),
        agent_name: "方案专家".to_string(),
        is_group_chat: true,
        allow_handoff: true,
        ..Default::default()
    };
    assert_eq!(group.list_tools(&scope).len(), 1);

    let mut effects = McpTurnEffects::default();
    effects.push_written_room_doc(McpWrittenRoomDoc {
        id: 42,
        title: "接口国密安全方案".to_string(),
        category: "design".to_string(),
        summary: "SM4-GCM 方案".to_string(),
        version: 1,
        action: "created".to_string(),
    });

    // Self handoff must be rejected
    let mut self_args = Map::new();
    self_args.insert("to_members".to_string(), json!(["方案专家"]));
    self_args.insert("task".to_string(), json!("自己接自己"));
    assert!(group
        .call_tool("handoff_to_member", &self_args, &scope, &mut effects)
        .unwrap()
        .is_err());

    // Valid handoff to 审核专家 auto-links written doc #42 and strictly ignores Room 2's doc
    let mut ok_args = Map::new();
    ok_args.insert("to_members".to_string(), json!(["@审核专家"]));
    ok_args.insert("task".to_string(), json!("评审协议边界与 nonce 防重放设计"));
    ok_args.insert("provided".to_string(), json!(["SM4-GCM 加密方案", "XML 分层模型"]));
    ok_args.insert("room_doc_ids".to_string(), json!([other_doc.id]));
    let res = group
        .call_tool("handoff_to_member", &ok_args, &scope, &mut effects)
        .unwrap()
        .expect("valid handoff succeeds");
    assert!(res.contains("@审核专家"));

    let card = effects.handoff_card.expect("handoff card recorded");
    assert_eq!(card.to_agent_ids, vec![rev.id.clone()]);
    assert_eq!(card.to_names, vec!["审核专家"]);
    assert_eq!(card.task, "评审协议边界与 nonce 防重放设计");
    assert_eq!(card.provided.len(), 2);
    assert_eq!(card.room_docs.len(), 1);
    assert_eq!(card.room_docs[0].id, 42);

    // Key-based handoff (`@ag_x` / `ag_x`) resolves identically regardless of language.
    let mut key_effects = McpTurnEffects::default();
    let mut key_args = Map::new();
    key_args.insert("to_members".to_string(), json!([format!("@{}", rev.id)]));
    key_args.insert("task".to_string(), json!("Review plan"));
    let key_res = group
        .call_tool("handoff_to_member", &key_args, &scope, &mut key_effects)
        .unwrap()
        .expect("key-based handoff succeeds");
    assert!(key_res.contains("@审核专家"));
    let key_card = key_effects.handoff_card.expect("key handoff card recorded");
    assert_eq!(key_card.to_agent_ids, vec![rev.id]);
    assert_eq!(key_card.to_names, vec!["审核专家"]);

    let _ = std::fs::remove_dir_all(&dir);
}
