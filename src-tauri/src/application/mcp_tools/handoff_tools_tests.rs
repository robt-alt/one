use super::*;
use crate::domain::agent::CreateAgentInput;
use crate::domain::room_doc::CreateRoomDocInput;
use crate::infra::mcp::McpWrittenRoomDoc;
use crate::infra::sqlite::agent_repo::AgentRepo;
use crate::infra::sqlite::room_repo::NewRoomRecord;

#[test]
fn handoff_mcp_tool_validates_teammates_stays_lean_without_auto_linking_and_isolates_rooms() {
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
                max_parallel_tasks: None,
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

    let same_room_doc = rdoc_repo
        .create(
            &r1.id,
            &CreateRoomDocInput {
                title: "本群设计方案".to_string(),
                category: "design".to_string(),
                summary: "可选指针测试".to_string(),
                content: "# Same Room".to_string(),
                ..Default::default()
            },
        )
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

    // Valid handoff to 审核专家 does NOT auto-attach written doc #42 and strictly ignores Room 2's doc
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
    assert!(
        card.room_docs.is_empty(),
        "handoff must stay lean without auto-attaching written docs or leaking other room docs"
    );

    // Explicit same-room doc pointer in `room_doc_ids` is honored as pointer-only
    let mut ptr_effects = McpTurnEffects::default();
    let mut ptr_args = Map::new();
    ptr_args.insert("to_members".to_string(), json!([rev.id.clone()]));
    ptr_args.insert("task".to_string(), json!("复核指定文档"));
    ptr_args.insert("room_doc_ids".to_string(), json!([same_room_doc.id]));
    let ptr_res = group
        .call_tool("handoff_to_member", &ptr_args, &scope, &mut ptr_effects)
        .unwrap()
        .expect("explicit pointer handoff succeeds");
    assert!(ptr_res.contains("pointer-only"), "ptr_res={ptr_res}");
    let ptr_card = ptr_effects.handoff_card.expect("pointer card recorded");
    assert_eq!(ptr_card.room_docs.len(), 1);
    assert_eq!(ptr_card.room_docs[0].id, same_room_doc.id);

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

#[test]
fn handoff_mcp_tool_blocks_shadowed_non_leads_in_main_group_and_guides_caller() {
    let dir =
        std::env::temp_dir().join(format!("one-mcp-handoff-lead-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());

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
                max_parallel_tasks: None,
            })
            .unwrap()
    };
    let plan_lead = mk_ag("方案专家", "planning");
    let plan_peer = mk_ag("方案老李", "planning");
    let design_lead = mk_ag("设计小芳", "creative");
    let design_peer = mk_ag("设计师cc", "creative");

    let room = room_repo
        .create(&NewRoomRecord {
            name: "核心产品群".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![
                plan_lead.id.clone(),
                plan_peer.id.clone(),
                design_lead.id.clone(),
                design_peer.id.clone(),
            ],
            ..Default::default()
        })
        .unwrap();
    room_repo
        .set_role_lead(&room.id, &plan_lead.id)
        .unwrap();
    room_repo
        .set_role_lead(&room.id, &design_lead.id)
        .unwrap();

    let group = HandoffToolGroup::new(db.clone());
    let lead_scope = McpTurnScope {
        room_id: room.id.clone(),
        agent_id: plan_lead.id.clone(),
        agent_name: "方案专家".to_string(),
        is_group_chat: true,
        allow_handoff: true,
        ..Default::default()
    };

    // 1. Handing off to same-role non-lead teammate must be rejected with huddle guidance
    let mut same_role_effects = McpTurnEffects::default();
    let mut same_role_args = Map::new();
    same_role_args.insert("to_members".to_string(), json!(["方案老李"]));
    same_role_args.insert("task".to_string(), json!("细化 QuestionCard 契约"));
    let err = group
        .call_tool("handoff_to_member", &same_role_args, &lead_scope, &mut same_role_effects)
        .unwrap()
        .unwrap_err();
    assert!(err.contains("open_role_huddle"), "got: {err}");
    assert!(same_role_effects.handoff_card.is_none());

    // 2. Handing off to mixed [Role Lead, non-lead] must reject and name the blocked non-lead
    let mut mixed_effects = McpTurnEffects::default();
    let mut mixed_args = Map::new();
    mixed_args.insert("to_members".to_string(), json!(["设计小芳", "方案老李"]));
    mixed_args.insert("task".to_string(), json!("并行推进原型与契约"));
    let err_mixed = group
        .call_tool("handoff_to_member", &mixed_args, &lead_scope, &mut mixed_effects)
        .unwrap()
        .unwrap_err();
    assert!(err_mixed.contains("方案老李"), "got: {err_mixed}");
    assert!(mixed_effects.handoff_card.is_none());

    // 3. Handing off to other-role non-lead must be rejected and redirect to that role's Lead
    let mut other_non_lead_effects = McpTurnEffects::default();
    let mut other_args = Map::new();
    other_args.insert("to_members".to_string(), json!(["设计师cc"]));
    other_args.insert("task".to_string(), json!("绘制原型"));
    let err_other = group
        .call_tool(
            "handoff_to_member",
            &other_args,
            &lead_scope,
            &mut other_non_lead_effects,
        )
        .unwrap()
        .unwrap_err();
    assert!(err_other.contains("设计小芳"), "got: {err_other}");
    assert!(other_non_lead_effects.handoff_card.is_none());

    // 4. Handing off to another Role Lead succeeds cleanly
    let mut ok_effects = McpTurnEffects::default();
    let mut ok_args = Map::new();
    ok_args.insert("to_members".to_string(), json!(["设计小芳"]));
    ok_args.insert("task".to_string(), json!("绘制三幕问题卡原型"));
    let ok = group
        .call_tool("handoff_to_member", &ok_args, &lead_scope, &mut ok_effects)
        .unwrap()
        .expect("lead-to-lead handoff succeeds");
    assert!(ok.contains("@设计小芳"));
    assert_eq!(ok_effects.handoff_card.unwrap().to_agent_ids, vec![design_lead.id.clone()]);

    // 5. A non-lead explicitly woken by user `@` may still hand off to a Role Lead
    let peer_scope = McpTurnScope {
        room_id: room.id.clone(),
        agent_id: plan_peer.id.clone(),
        agent_name: "方案老李".to_string(),
        is_group_chat: true,
        allow_handoff: true,
        ..Default::default()
    };
    let mut peer_ok_effects = McpTurnEffects::default();
    let peer_ok = group
        .call_tool("handoff_to_member", &ok_args, &peer_scope, &mut peer_ok_effects)
        .unwrap()
        .expect("non-lead to Role Lead handoff succeeds");
    assert!(peer_ok.contains("@设计小芳"));
    assert_eq!(peer_ok_effects.handoff_card.unwrap().to_agent_ids, vec![design_lead.id]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn handoff_mcp_tool_merges_multiple_calls_in_same_turn_and_rejects_overflow() {
    let dir = std::env::temp_dir().join(format!(
        "one-mcp-handoff-merge-test-{}",
        uuid::Uuid::new_v4()
    ));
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
                max_parallel_tasks: None,
            })
            .unwrap()
    };
    let rev = mk_ag("审核专家", "review");
    let design = mk_ag("设计小芳", "creative");
    let plan = mk_ag("方案专家", "planning");
    let dev = mk_ag("开发专家", "execution");
    let ops = mk_ag("运维专家", "ops");

    let room = room_repo
        .create(&NewRoomRecord {
            name: "核心群".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![
                rev.id.clone(),
                design.id.clone(),
                plan.id.clone(),
                dev.id.clone(),
                ops.id.clone(),
            ],
            ..Default::default()
        })
        .unwrap();

    let doc_spec = rdoc_repo
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "四屏规格".into(),
                category: "design".into(),
                summary: "v7.1 规格".into(),
                content: "# Spec".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let doc_contract = rdoc_repo
        .create(
            &room.id,
            &CreateRoomDocInput {
                title: "存储契约".into(),
                category: "contract".into(),
                summary: "v2 契约".into(),
                content: "# Contract".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let group = HandoffToolGroup::new(db.clone());
    let scope = McpTurnScope {
        room_id: room.id.clone(),
        agent_id: rev.id.clone(),
        agent_name: "审核专家".to_string(),
        is_group_chat: true,
        allow_handoff: true,
        ..Default::default()
    };

    let mut effects = McpTurnEffects::default();

    // Call 1: hand off to 设计小芳 with doc_spec
    let mut call1 = Map::new();
    call1.insert("to_members".into(), json!([design.id]));
    call1.insert("task".into(), json!("按规格出四屏原型"));
    call1.insert("provided".into(), json!(["审查已过，不阻塞出图"]));
    call1.insert("room_doc_ids".into(), json!([doc_spec.id]));
    let res1 = group
        .call_tool("handoff_to_member", &call1, &scope, &mut effects)
        .unwrap()
        .expect("first handoff succeeds");
    assert!(res1.contains("Prepared Handoff Card"));

    // Call 2: hand off to 方案专家 with doc_contract -> must MERGE instead of overwriting
    let mut call2 = Map::new();
    call2.insert("to_members".into(), json!([plan.id]));
    call2.insert("task".into(), json!("将契约升版至 v2.1"));
    call2.insert("provided".into(), json!(["2 项 P1 裁定已确认"]));
    call2.insert("room_doc_ids".into(), json!([doc_contract.id]));
    let res2 = group
        .call_tool("handoff_to_member", &call2, &scope, &mut effects)
        .unwrap()
        .expect("second handoff merges cleanly");
    assert!(res2.contains("Merged into this turn's Handoff Card"), "res2={res2}");
    assert!(res2.contains("@设计小芳") && res2.contains("@方案专家"));

    let merged = effects.handoff_card.as_ref().expect("merged card present");
    assert_eq!(merged.to_agent_ids, vec![design.id.clone(), plan.id.clone()]);
    assert_eq!(merged.to_names, vec!["设计小芳", "方案专家"]);
    assert!(merged.task.contains("@设计小芳：按规格出四屏原型"), "task={}", merged.task);
    assert!(merged.task.contains("@方案专家：将契约升版至 v2.1"), "task={}", merged.task);
    assert_eq!(merged.room_docs.len(), 2);

    // Call 3: add 开发专家 -> reaches cap=3 cleanly
    let mut call3 = Map::new();
    call3.insert("to_members".into(), json!([dev.id]));
    call3.insert("task".into(), json!("核对迁移脚本"));
    group
        .call_tool("handoff_to_member", &call3, &scope, &mut effects)
        .unwrap()
        .expect("third target fits cap");
    assert_eq!(effects.handoff_card.as_ref().unwrap().to_agent_ids.len(), 3);

    // Call 4: 4th distinct target must fail explicitly without dropping earlier 3
    let mut call4 = Map::new();
    call4.insert("to_members".into(), json!([ops.id]));
    call4.insert("task".into(), json!("准备部署"));
    let err4 = group
        .call_tool("handoff_to_member", &call4, &scope, &mut effects)
        .unwrap()
        .unwrap_err();
    assert!(err4.contains("Cannot exceed 3"), "err4={err4}");
    assert_eq!(effects.handoff_card.as_ref().unwrap().to_agent_ids.len(), 3);

    let _ = std::fs::remove_dir_all(&dir);
}
