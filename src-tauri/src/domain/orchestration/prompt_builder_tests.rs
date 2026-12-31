use super::*;

#[test]
fn incoming_handoff_section_inlines_room_docs_and_pointers_in_zh_and_en() {
    let card = HandoffCard {
        to_agent_ids: vec!["ag_rev".to_string()],
        to_names: vec!["审核专家".to_string()],
        task: "核查 SM4-GCM 密钥轮换与 nonce 防重放窗口".to_string(),
        provided: vec!["已完成国密传输层方案".to_string(), "补齐四层 XML 建模".to_string()],
        room_docs: vec![],
    };
    let doc1 = RoomDoc {
        id: 1,
        room_id: "r1".to_string(),
        title: "书库接口国密安全设计方案".to_string(),
        category: "design".to_string(),
        summary: "SM4-GCM 方案".to_string(),
        content: "## 一、算法选型\n采用 SM4-GCM 128位密钥。".to_string(),
        author_agent_id: "ag_arch".to_string(),
        author_name: "方案专家".to_string(),
        source_msg_id: Some(120),
        parent_doc_id: None,
        relation: String::new(),
        version: 2,
        promoted_project_doc_id: None,
        promoted_version: 0,
        created_at: 0.0,
        updated_at: 0.0,
    };
    let extra = vec![HandoffDocRef {
        id: 3,
        title: "错误码映射表".to_string(),
        version: 1,
    }];

    let zh = build_incoming_handoff_section(
        "方案专家",
        &card,
        &[(doc1.clone(), false)],
        &extra,
        true,
        PromptLocale::ZhCn,
    );
    assert!(zh.contains("【交接任务卡（来自 @方案专家 → @审核专家"));
    assert!(zh.contains("要干什么：核查 SM4-GCM 密钥轮换与 nonce 防重放窗口"));
    assert!(zh.contains("【随交接卡自动联动的群内文档正文"));
    assert!(zh.contains("## 一、算法选型"));
    assert!(zh.contains("群文档 #3《错误码映射表》v1（可通过 One 平台 MCP 查阅全文）"));
    assert!(!zh.contains("read_room_doc"));

    let en = build_incoming_handoff_section(
        "Architect",
        &card,
        &[(doc1, true)],
        &extra,
        false,
        PromptLocale::EnUs,
    );
    assert!(en.contains("[Incoming Handoff Task Card"));
    assert!(en.contains("[Auto-Linked Room Document Content"));
    assert!(en.contains("[READ_ROOM_DOC: #1]"));
    assert!(en.contains("[READ_ROOM_DOC: #3]"));
}

#[test]
fn platform_mcp_tool_manifest_renders_fresh_and_resume_cleanly() {
    assert_eq!(
        format_platform_mcp_tool_manifest("one", &[], false, PromptLocale::ZhCn),
        None
    );
    let tools = vec![
        (
            "launch_work_order".to_string(),
            "Submit an isolated Workbench task.".to_string(),
        ),
        (
            "future_tool".to_string(),
            "Newly registered MCP tool.".to_string(),
        ),
    ];

    let fresh_zh =
        format_platform_mcp_tool_manifest("one", &tools, false, PromptLocale::ZhCn)
            .expect("fresh zh manifest");
    assert!(fresh_zh.contains("server: one"));
    assert!(fresh_zh.contains("- `launch_work_order`: Submit an isolated Workbench task."));
    assert!(fresh_zh.contains("- `future_tool`: Newly registered MCP tool."));

    let resume_en =
        format_platform_mcp_tool_manifest("one", &tools, true, PromptLocale::EnUs)
            .expect("resume en manifest");
    assert_eq!(
        resume_en,
        "[One Platform MCP (server: one) Tools This Turn] `launch_work_order`, `future_tool`"
    );
}

#[test]
fn huddle_prompts_use_agent_first_protocol_without_main_group_human_boilerplate() {
    let lead = Agent {
        id: "ag_lead".into(),
        name: "开发专家".into(),
        title: "execution".into(),
        personality: String::new(),
        avatar_emoji: "🛠".into(),
        avatar_color: "#000".into(),
        provider: "qodercli".into(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: String::new(),
        default_cwd: String::new(),
        sandbox_mode: "readonly".into(),
        enabled_skills: vec![],
        node_id: String::new(),
        ephemeral_order_id: String::new(),
        max_parallel_tasks: None,
        created_at: 0.0,
        updated_at: 0.0,
    };
    let huddle = Room {
        id: "rm_huddle".into(),
        name: "内核选型讨论".into(),
        kind: "group".into(),
        chat_mode: "group".to_string(),
        cwd: "/tmp/proj".into(),
        space_id: String::new(),
        auto_relay: true,
        max_hops: 6,
        blackboard: String::new(),
        active_goal: String::new(),
        active_goal_since_msg_id: 0,
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: false,
        admin_agent_id: String::new(),
        admin_agent: None,
        admin_provider: String::new(),
        admin_model: String::new(),
        admin_effort: String::new(),
        source_kind: String::new(),
        source_session_id: String::new(),
        workspace_id: "ws_1".into(),
        pinned: false,
        paused: false,
        last_read_msg_id: 0,
        unread_count: 0,
        dissolved_at: None,
        parent_room_id: "rm_parent".into(),
        parent_msg_id: Some(10),
        huddle_role_key: "execution".into(),
        huddle_lead_agent_id: "ag_lead".into(),
        huddle_status: "active".into(),
        huddle_context_scope: Default::default(),
        created_at: 0.0,
        updated_at: 0.0,
        members: vec![],
        message_count: 0,
        last_message: None,
    };

    let fresh = build_turn_prompt(
        &lead,
        &huddle,
        &[],
        &[],
        "Proj",
        &[],
        &[],
        &[],
        &[],
        false,
        1,
        6,
        true,
        PromptLocale::ZhCn,
    );
    assert!(fresh.contains("AGENT_FIRST_CHANNEL"));
    assert!(fresh.contains("PASS_BY_REFERENCE"));
    assert!(fresh.contains("NO_HUMAN_READER"));
    assert!(!fresh.contains("[SUMMARY:"));
    assert!(!fresh.contains("【结论: APPROVED】"));
    assert!(!fresh.contains("前提优先"));

    let resume = build_turn_prompt(
        &lead,
        &huddle,
        &[],
        &[],
        "Proj",
        &[],
        &[],
        &[],
        &[],
        true,
        2,
        6,
        true,
        PromptLocale::ZhCn,
    );
    assert!(resume.contains("HUDDLE_RESUME | AGENT_FIRST"));
    assert!(resume.contains("REF:#id"));
    assert!(!resume.contains("[SUMMARY:"));
    assert!(!resume.contains("launch_work_order"));

    let synth = build_huddle_synthesize_prompt("内核选型", "开发专家", "A>B | P0:AGPL", PromptLocale::ZhCn);
    assert!(synth.contains("解码并翻译"));
    assert!(synth.contains("面向主群人类读者"));

    // Verify live Role Huddle lifecycle snapshot handles all 4 states cleanly (both same-role & cross-role).
    assert_eq!(format_role_huddle_status_section(None, PromptLocale::ZhCn), None);
    let active_note =
        format_role_huddle_status_section(Some(&huddle), PromptLocale::ZhCn).unwrap();
    assert!(active_note.contains("进行中：角色小群「内核选型讨论」（讨论中）"));

    let mut cross_active = huddle.clone();
    cross_active.huddle_role_key = "cross_role".into();
    let cross_note =
        format_role_huddle_status_section(Some(&cross_active), PromptLocale::ZhCn).unwrap();
    assert!(cross_note.contains("进行中：跨角色小群「内核选型讨论」（讨论中）"));

    let mut terminated = huddle.clone();
    terminated.huddle_status = "terminated".into();
    terminated.dissolved_at = Some(1.0);
    let term_note =
        format_role_huddle_status_section(Some(&terminated), PromptLocale::ZhCn).unwrap();
    assert!(term_note.contains("已由用户手动终止归档"));
    assert!(term_note.contains("可直接发起新小群"));

    let mut concluded = huddle.clone();
    concluded.huddle_status = "concluded".into();
    concluded.dissolved_at = Some(1.0);
    let conc_note =
        format_role_huddle_status_section(Some(&concluded), PromptLocale::EnUs).unwrap();
    assert!(conc_note.contains("No active huddle"));

    // Main-group resume prompt reinforces the read-only -> sandbox Workbench boundary
    // without hardcoding CLI/MCP tool names, while huddles remain exempt.
    let mut main_group = huddle.clone();
    main_group.parent_room_id.clear();
    main_group.huddle_status.clear();
    let main_resume = build_turn_prompt(
        &lead,
        &main_group,
        &[],
        &[],
        "Proj",
        &[],
        &[],
        &[],
        &[],
        true,
        1,
        0,
        true,
        PromptLocale::ZhCn,
    );
    assert!(main_resume.contains("群聊刻意只读"));
    assert!(main_resume.contains("One 平台 MCP 执行工具"));
    assert!(!main_resume.contains("Bash/Write/Edit"));
    assert!(!main_resume.contains("launch_work_order"));
}

#[test]
fn sequential_commentary_section_renders_bilingual_anti_repetition_directive() {
    assert_eq!(
        build_sequential_commentary_section(&[], PromptLocale::ZhCn),
        ""
    );
    let zh = build_sequential_commentary_section(&["设计小芳".into()], PromptLocale::ZhCn);
    assert!(zh.contains("【接力评议】"));
    assert!(zh.contains("设计小芳"));
    assert!(zh.contains("严禁复述"));

    let en = build_sequential_commentary_section(
        &["Designer".into(), "Planner".into()],
        PromptLocale::EnUs,
    );
    assert!(en.contains("[Relay Commentary]"));
    assert!(en.contains("Designer, Planner"));
    assert!(en.contains("Do NOT repeat"));

    let zh_handoff = build_sequential_handoff_section(&["设计小芳".into()], PromptLocale::ZhCn);
    assert!(zh_handoff.contains("【顺次交接提示】"));
    assert!(zh_handoff.contains("交接任务卡分配给你的职责"));
    let en_handoff = build_sequential_handoff_section(&["Designer".into()], PromptLocale::EnUs);
    assert!(en_handoff.contains("[Sequential Handoff Note]"));
    assert!(en_handoff.contains("Handoff Card"));
}

#[test]
fn main_group_roster_marks_shadowed_non_leads_as_huddle_only_bilingually() {
    let mk_member = |id: &str, name: &str, title: &str, is_role_lead: bool| -> crate::domain::room::RoomMember {
        crate::domain::room::RoomMember {
            agent: Agent {
                id: id.into(),
                name: name.into(),
                title: title.into(),
                personality: String::new(),
                avatar_emoji: "🤖".into(),
                avatar_color: "#2563eb".into(),
                provider: "codex".into(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".into(),
                enabled_skills: vec![],
                node_id: String::new(),
                ephemeral_order_id: String::new(),
                max_parallel_tasks: None,
                created_at: 0.0,
                updated_at: 0.0,
            },
            room_nickname: String::new(),
            display_name: name.into(),
            is_role_lead,
            last_seen_msg_id: 0,
            session: crate::domain::room::RoomSession {
                provider_session_id: String::new(),
                fork_from_session_id: String::new(),
                turn_count: 0,
                status: "idle".into(),
                last_error: String::new(),
                session_usage: None,
            },
        }
    };

    let mut room: Room = serde_json::from_value(serde_json::json!({
        "id": "rm_main",
        "name": "Main",
        "kind": "group",
        "cwd": "",
        "workspace_id": "ws_1",
        "auto_relay": true,
        "max_hops": 6,
        "pinned": false,
        "blackboard": "",
        "active_goal": "",
        "active_goal_since_msg_id": 0,
        "user_nickname": "",
        "avatar_emoji": "",
        "avatar_color": "",
        "avatar_url": "",
        "admin_enabled": true,
        "admin_agent_id": "ag_1",
        "admin_provider": "",
        "admin_model": "",
        "admin_effort": "",
        "source_kind": "",
        "source_session_id": "",
        "last_read_msg_id": 0,
        "unread_count": 0,
        "dissolved_at": null,
        "parent_room_id": "",
        "parent_msg_id": null,
        "huddle_role_key": "",
        "huddle_lead_agent_id": "",
        "huddle_status": "",
        "huddle_context_scope": {},
        "paused": false,
        "message_count": 0,
        "created_at": 0.0,
        "updated_at": 0.0,
        "members": [],
        "admin_agent": null,
        "last_message": null
    }))
    .unwrap();
    room.members = vec![
        mk_member("ag_2", "方案专家", "planning", true),
        mk_member("ag_6", "方案老李", "planning", false),
        mk_member("ag_4", "开发专家", "execution", true),
    ];

    let zh = format_member_roster_desc(&room, PromptLocale::ZhCn);
    assert!(zh.contains("@ag_2 方案专家（规划与方案·主骨干）"), "zh={zh}");
    assert!(zh.contains("@ag_6 方案老李（规划与方案·仅小群）"), "zh={zh}");
    assert!(zh.contains("@ag_4 开发专家（执行与实现）"), "zh={zh}");

    let en = format_member_roster_desc(&room, PromptLocale::EnUs);
    assert!(en.contains("@ag_2 方案专家 (Planning & Strategy, Lead)"), "en={en}");
    assert!(en.contains("@ag_6 方案老李 (Planning & Strategy, huddle-only)"), "en={en}");
}

#[test]
fn pointer_only_handoff_and_incremental_room_doc_toc_render_read_badges_bilingually() {
    let card = HandoffCard {
        to_agent_ids: vec!["ag_design".to_string()],
        to_names: vec!["设计师cc".to_string()],
        task: "按最新规格调整状态角标".to_string(),
        provided: vec!["评审结论已落盘".to_string()],
        room_docs: vec![],
    };
    let pointers = vec![
        HandoffDocRef {
            id: 39,
            title: "四屏规格".to_string(),
            version: 2,
        },
        HandoffDocRef {
            id: 36,
            title: "存储契约".to_string(),
            version: 3,
        },
        HandoffDocRef {
            id: 42,
            title: "验收报告".to_string(),
            version: 1,
        },
    ];
    let mut read_versions = HashMap::new();
    read_versions.insert(39, 2); // read latest
    read_versions.insert(36, 2); // outdated (v2 -> v3)

    let zh = build_incoming_handoff_section_with_read_state(
        "审核专家",
        &card,
        &[],
        &pointers,
        Some(&read_versions),
        true,
        PromptLocale::ZhCn,
    );
    assert!(!zh.contains("自动联动的群内文档正文"), "zh={zh}");
    assert!(zh.contains("关联群文档（按需调阅"), "zh={zh}");
    assert!(zh.contains("群文档 #39《四屏规格》v2（你已读最新"), "zh={zh}");
    assert!(zh.contains("群文档 #36《存储契约》v3（你曾读 v2→现 v3"), "zh={zh}");
    assert!(zh.contains("群文档 #42《验收报告》v1（未读"), "zh={zh}");

    let en = build_incoming_handoff_section_with_read_state(
        "Reviewer",
        &card,
        &[],
        &pointers,
        Some(&read_versions),
        true,
        PromptLocale::EnUs,
    );
    assert!(!en.contains("[Auto-Linked Room Document Content"), "en={en}");
    assert!(en.contains("you read latest"), "en={en}");
    assert!(en.contains("you read v2→v3"), "en={en}");
    assert!(en.contains("unread"), "en={en}");

    // Incremental room-doc TOC + MCP tool manifest delta gating on resume
    let updated_doc = RoomDoc {
        id: 36,
        room_id: "rm_main".to_string(),
        title: "存储契约".to_string(),
        category: "contract".to_string(),
        summary: "补齐两项 P1 字段".to_string(),
        content: "# Contract".to_string(),
        author_agent_id: "ag_plan".to_string(),
        author_name: "方案专家".to_string(),
        source_msg_id: None,
        parent_doc_id: None,
        relation: String::new(),
        version: 3,
        promoted_project_doc_id: None,
        promoted_version: 0,
        created_at: 0.0,
        updated_at: 0.0,
    };
    let agent = Agent {
        id: "ag_design".into(),
        name: "设计师cc".into(),
        title: "creative".into(),
        personality: String::new(),
        avatar_emoji: "🎨".into(),
        avatar_color: "#2563eb".into(),
        provider: "claude".into(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: String::new(),
        default_cwd: String::new(),
        sandbox_mode: "readonly".into(),
        enabled_skills: vec![],
        node_id: String::new(),
        ephemeral_order_id: String::new(),
        max_parallel_tasks: None,
        created_at: 0.0,
        updated_at: 0.0,
    };
    let room: Room = serde_json::from_value(serde_json::json!({
        "id": "rm_main",
        "name": "产品群",
        "kind": "group",
        "cwd": "",
        "workspace_id": "ws_1",
        "auto_relay": true,
        "max_hops": 6,
        "pinned": false,
        "blackboard": "",
        "active_goal": "",
        "active_goal_since_msg_id": 0,
        "user_nickname": "",
        "avatar_emoji": "",
        "avatar_color": "",
        "avatar_url": "",
        "admin_enabled": false,
        "admin_agent_id": "",
        "admin_provider": "",
        "admin_model": "",
        "admin_effort": "",
        "source_kind": "",
        "source_session_id": "",
        "last_read_msg_id": 0,
        "unread_count": 0,
        "dissolved_at": null,
        "parent_room_id": "",
        "parent_msg_id": null,
        "huddle_role_key": "",
        "huddle_lead_agent_id": "",
        "huddle_status": "",
        "huddle_context_scope": {},
        "paused": false,
        "message_count": 0,
        "created_at": 0.0,
        "updated_at": 0.0,
        "members": [],
        "admin_agent": null,
        "last_message": null
    }))
    .unwrap();
    let tools = vec![("list_room_docs".to_string(), "List docs".to_string())];
    let mut delta = ContextDeltaFlags::include_all();
    delta.include_roster = false;
    delta.include_mcp_tools = false;
    delta.updated_room_docs = true;

    let prompt_zh = build_turn_prompt_with_memory(
        &agent,
        &room,
        &[],
        &[],
        "Proj",
        &[],
        RoomDocPromptView {
            docs: std::slice::from_ref(&updated_doc),
            read_versions: Some(&read_versions),
            is_incremental: true,
        },
        &[],
        &[],
        &[],
        true,
        2,
        6,
        true,
        PromptLocale::ZhCn,
        None,
        None,
        None,
        None,
        delta,
        GoalTurnPolicy::default(),
        &tools,
        None,
    );
    assert!(prompt_zh.contains("【本群内文档增量更新"), "prompt_zh={prompt_zh}");
    assert!(prompt_zh.contains("你曾读v2→现v3"), "prompt_zh={prompt_zh}");
    assert!(
        prompt_zh.contains("mode=\"outline\""),
        "incremental TOC should remind agents to inspect outline first: {prompt_zh}"
    );
    assert!(
        !prompt_zh.contains("本回合可用工具"),
        "unchanged MCP tool catalog must be omitted on resume: {prompt_zh}"
    );
}

#[test]
fn room_doc_toc_shows_size_and_section_badges_only_for_large_or_structured_docs() {
    let short_doc = RoomDoc {
        id: 1,
        room_id: "rm_1".into(),
        title: "短备忘".into(),
        category: "note".into(),
        summary: "简短记录".into(),
        content: "# 概述\n几行短内容".into(),
        author_agent_id: "ag_1".into(),
        author_name: "小芳".into(),
        source_msg_id: None,
        parent_doc_id: None,
        relation: String::new(),
        version: 1,
        promoted_project_doc_id: None,
        promoted_version: 0,
        created_at: 0.0,
        updated_at: 0.0,
    };
    let large_doc = RoomDoc {
        id: 36,
        room_id: "rm_1".into(),
        title: "完整契约".into(),
        category: "contract".into(),
        summary: "结构化长文档".into(),
        content: format!(
            "# 1 背景\n{}\n## 2 数据表\n{}\n## 3 接口\n{}\n",
            "正文段落".repeat(160),
            "字段说明".repeat(160),
            "接口约束".repeat(160),
        ),
        author_agent_id: "ag_2".into(),
        author_name: "方案老李".into(),
        source_msg_id: None,
        parent_doc_id: None,
        relation: String::new(),
        version: 3,
        promoted_project_doc_id: None,
        promoted_version: 0,
        created_at: 0.0,
        updated_at: 0.0,
    };

    let zh_lines = build_room_doc_toc_lines(&[short_doc.clone(), large_doc.clone()], PromptLocale::ZhCn);
    assert!(!zh_lines[0].contains("字"), "short doc should omit size badge: {}", zh_lines[0]);
    assert!(
        zh_lines[1].contains("k字·3节"),
        "large structured doc should expose size+section badge: {}",
        zh_lines[1]
    );

    let en_lines = build_room_doc_toc_lines(&[short_doc, large_doc], PromptLocale::EnUs);
    assert!(!en_lines[0].contains("c·"), "short EN doc should omit size badge: {}", en_lines[0]);
    assert!(
        en_lines[1].contains("kc·3s"),
        "large structured EN doc should expose size+section badge: {}",
        en_lines[1]
    );
}
