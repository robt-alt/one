use super::*;
use crate::domain::agent::CreateAgentInput;
use crate::infra::mcp::McpWrittenRoomDoc;
use crate::infra::sqlite::room_repo::NewRoomRecord;
use crate::infra::sqlite::Database;

#[allow(clippy::too_many_arguments)]
pub(crate) fn process_agent_reply(
    room_id: &str,
    agent_id: &str,
    agent: Agent,
    room: Room,
    display_name: String,
    raw_reply: &str,
    thinking_text: &str,
    fetched_topics_used: &[i64],
    fetched_docs_used: &[(i64, String, i64)],
    cited_docs_used: &[(i64, String)],
    duration_ms: i64,
    hop: i32,
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
    triggered_by_name: &str,
    mcp_effects: &McpTurnEffects,
    agent_repo: &AgentRepo,
    room_repo: &RoomRepo,
) -> ProcessedReply {
    process_agent_reply_with_goal_policy(
        room_id,
        agent_id,
        agent,
        room,
        display_name,
        raw_reply,
        thinking_text,
        fetched_topics_used,
        fetched_docs_used,
        cited_docs_used,
        duration_ms,
        hop,
        trace_id,
        parent_msg_id,
        triggered_by_name,
        mcp_effects,
        &[],
        agent_repo,
        room_repo,
        false,
    )
}

fn setup_room_fixture() -> (std::path::PathBuf, Database, Agent, Agent, Room) {
    let dir =
        std::env::temp_dir().join(format!("one-reply-handoff-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let mk = |name: &str, title: &str| {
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
    let arch = mk("方案专家", "planning");
    let rev = mk("审核专家", "review");
    let room = room_repo
        .create(&NewRoomRecord {
            name: "协议研发群".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![arch.id.clone(), rev.id.clone()],
            ..Default::default()
        })
        .unwrap();
    (dir, db, arch, rev, room)
}

#[test]
fn handoff_card_stays_lean_without_auto_dragging_docs_and_respects_need_human() {
    let (dir, db, arch, rev, room) = setup_room_fixture();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());

    // Case 1: MCP HandoffCard stays lean (does NOT auto-drag written room docs) and strips redundant `交接: @审核专家`
    let mut mcp_effects = McpTurnEffects::default();
    mcp_effects.push_written_room_doc(McpWrittenRoomDoc {
        id: 7,
        title: "接口国密安全方案".to_string(),
        category: "design".to_string(),
        summary: "SM4-GCM+SM3方案".to_string(),
        version: 2,
        action: "updated".to_string(),
    });
    mcp_effects.handoff_card = Some(HandoffCard {
        to_agent_ids: vec![rev.id.clone()],
        to_names: vec!["审核专家".to_string()],
        task: "评审 nonce 防重放与密钥轮换边界".to_string(),
        provided: vec!["已更新国密加密架构与数据模型".to_string()],
        room_docs: vec![],
    });

    let p1 = process_agent_reply_with_goal_policy(
        &room.id,
        &arch.id,
        arch.clone(),
        room.clone(),
        "方案专家".to_string(),
        "已按审查建议补齐数据模型。\n交接: @审核专家\n[SUMMARY: 补齐数据模型交审核复审]",
        "",
        &[],
        &[],
        &[],
        1200,
        1,
        Some(10),
        Some(10),
        "我",
        &mcp_effects,
        &[],
        &agent_repo,
        &room_repo,
        false,
    );
    assert_eq!(p1.mentioned_ids, vec![rev.id.clone()]);
    assert!(!p1.clean_reply.contains("交接:"));
    let card1 = p1.handoff_card.expect("handoff card present");
    assert!(
        card1.room_docs.is_empty(),
        "written room docs must not be forcibly auto-attached to handoff cards"
    );
    assert!(p1.meta.get("handoff_card").is_some());

    // Case 2: Non-MCP `[HANDOFF: ...]` only (no prose) synthesizes clean bubble and binds room doc
    let rdocs = vec![RoomDoc {
        id: 9,
        room_id: room.id.clone(),
        title: "接收数据分层模型".to_string(),
        category: "contract".to_string(),
        summary: "四层信封定义".to_string(),
        content: "# Model".to_string(),
        author_agent_id: arch.id.clone(),
        author_name: "方案专家".to_string(),
        source_msg_id: Some(11),
        parent_doc_id: None,
        relation: String::new(),
        version: 3,
        promoted_project_doc_id: None,
        promoted_version: 0,
        created_at: 0.0,
        updated_at: 0.0,
    }];
    let p2 = process_agent_reply_with_goal_policy(
        &room.id,
        &arch.id,
        arch.clone(),
        room.clone(),
        "方案专家".to_string(),
        "[HANDOFF: to=@审核专家|task=核查 XML 信封字段校验规则|provided=四层契约已定稿|docs=#9]",
        "",
        &[],
        &[],
        &[],
        800,
        1,
        Some(12),
        Some(12),
        "我",
        &McpTurnEffects::default(),
        &rdocs,
        &agent_repo,
        &room_repo,
        false,
    );
    assert!(!p2.clean_reply.contains("[HANDOFF"));
    assert!(p2.clean_reply.contains("@审核专家"));
    let card2 = p2.handoff_card.expect("fallback directive parsed");
    assert_eq!(card2.room_docs.len(), 1);
    assert_eq!(card2.room_docs[0].id, 9);
    assert_eq!(card2.room_docs[0].version, 3);

    // Case 3: Legacy standalone `交接: @审核专家` auto-synthesizes card without auto-dragging fetched docs
    let mut fetched_effects = McpTurnEffects::default();
    fetched_effects.push_fetched_room_doc(9, "接收数据分层模型".to_string(), 3);
    let p3 = process_agent_reply_with_goal_policy(
        &room.id,
        &arch.id,
        arch.clone(),
        room.clone(),
        "方案专家".to_string(),
        "我已核对完字段映射。\n交接: @审核专家 复核异常重试逻辑\n[SUMMARY: 字段映射核对完成]",
        "",
        &[],
        &[],
        &[],
        900,
        1,
        Some(13),
        Some(13),
        "我",
        &fetched_effects,
        &rdocs,
        &agent_repo,
        &room_repo,
        false,
    );
    let card3 = p3.handoff_card.expect("legacy handoff synthesized");
    assert_eq!(card3.task, "复核异常重试逻辑");
    assert!(
        card3.room_docs.is_empty(),
        "fetched room docs must not be forcibly dragged into legacy handoff cards"
    );

    // Case 4: Hard Priority #1 — NEED_HUMAN clears any conflicting handoff card & mentions
    let p4 = process_agent_reply_with_goal_policy(
        &room.id,
        &arch.id,
        arch.clone(),
        room.clone(),
        "方案专家".to_string(),
        "仍需确认对方是否支持国密算法。\n【结论: NEED_HUMAN】",
        "",
        &[],
        &[],
        &[],
        600,
        1,
        Some(14),
        Some(14),
        "我",
        &mcp_effects,
        &rdocs,
        &agent_repo,
        &room_repo,
        false,
    );
    assert!(p4.handoff_card.is_none());
    assert!(p4.mentioned_ids.is_empty());
    assert!(p4.meta.get("handoff_card").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn main_group_reply_processing_filters_shadowed_non_leads_from_handoffs_and_mentions() {
    let dir = std::env::temp_dir().join(format!(
        "one-reply-lead-guard-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open(&dir.join("test.sqlite3")).unwrap();
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let mk = |name: &str, title: &str| {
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
    let plan_lead = mk("方案专家", "planning");
    let plan_peer = mk("方案老李", "planning");
    let dev_lead = mk("开发专家", "execution");
    let mut room = room_repo
        .create(&NewRoomRecord {
            name: "主群".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            member_ids: vec![plan_lead.id.clone(), plan_peer.id.clone(), dev_lead.id.clone()],
            ..Default::default()
        })
        .unwrap();
    room_repo.set_role_lead(&room.id, &plan_lead.id).unwrap();
    room_repo.set_role_lead(&room.id, &dev_lead.id).unwrap();
    room = room_repo.get(&room.id).unwrap().unwrap();

    // Case 1: Text `[HANDOFF:]` containing both a non-lead and a Role Lead keeps ONLY the Role Lead
    let p_dir = process_agent_reply_with_goal_policy(
        &room.id,
        &plan_lead.id,
        plan_lead.clone(),
        room.clone(),
        "方案专家".to_string(),
        "[HANDOFF: to=@方案老李,@开发专家|task=细化存储与IPC契约|provided=总纲定稿]",
        "",
        &[],
        &[],
        &[],
        500,
        1,
        Some(20),
        Some(20),
        "我",
        &McpTurnEffects::default(),
        &[],
        &agent_repo,
        &room_repo,
        false,
    );
    assert_eq!(p_dir.mentioned_ids, vec![dev_lead.id.clone()]);
    let card = p_dir.handoff_card.expect("lead target preserved");
    assert_eq!(card.to_agent_ids, vec![dev_lead.id.clone()]);
    assert_eq!(card.to_names, vec!["开发专家"]);

    // Case 2: Legacy `交接: @方案老李` targeting ONLY a shadowed non-lead drops the wake completely
    let p_legacy = process_agent_reply_with_goal_policy(
        &room.id,
        &plan_lead.id,
        plan_lead.clone(),
        room.clone(),
        "方案专家".to_string(),
        "已整理完初稿。\n交接: @方案老李 补齐字段表",
        "",
        &[],
        &[],
        &[],
        500,
        1,
        Some(21),
        Some(21),
        "我",
        &McpTurnEffects::default(),
        &[],
        &agent_repo,
        &room_repo,
        false,
    );
    assert!(p_legacy.mentioned_ids.is_empty());
    assert!(p_legacy.handoff_card.is_none());

    // Case 3: Inside a child Role Huddle, non-lead peers are NOT shadowed and CAN be woken
    let mut huddle = room.clone();
    huddle.id = "rm_huddle_child".to_string();
    huddle.parent_room_id = room.id.clone();
    huddle.huddle_role_key = "planning".to_string();
    huddle.huddle_lead_agent_id = plan_lead.id.clone();
    huddle.huddle_status = "active".to_string();
    let p_huddle = process_agent_reply_with_goal_policy(
        &huddle.id,
        &plan_lead.id,
        plan_lead.clone(),
        huddle.clone(),
        "方案专家".to_string(),
        "请校验边界。\nNEXT: @方案老李",
        "",
        &[],
        &[],
        &[],
        300,
        1,
        Some(22),
        Some(22),
        "我",
        &McpTurnEffects::default(),
        &[],
        &agent_repo,
        &room_repo,
        false,
    );
    assert_eq!(p_huddle.mentioned_ids, vec![plan_peer.id]);

    let _ = std::fs::remove_dir_all(&dir);
}
