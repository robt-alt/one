use super::*;
use serde_json::json;

fn mk_member(id: &str, name: &str, title: &str) -> RoomMember {
    serde_json::from_value(json!({
        "id": id,
        "name": name,
        "title": title,
        "personality": "",
        "avatar_emoji": "🤖",
        "avatar_color": "#1456f0",
        "provider": "codex",
        "model": "",
        "reasoning_effort": "",
        "role_prompt": "",
        "default_cwd": "",
        "sandbox_mode": "readonly",
        "enabled_skills": [],
        "created_at": 0.0,
        "updated_at": 0.0,
        "room_nickname": "",
        "display_name": name,
        "last_seen_msg_id": 0,
        "session": {
            "provider_session_id": "",
            "fork_from_session_id": "",
            "turn_count": 0,
            "status": "idle",
            "last_error": ""
        }
    }))
    .unwrap()
}

fn mk_room(members: &[RoomMember]) -> Room {
    serde_json::from_value(json!({
        "id": "rm_test",
        "name": "Test Group",
        "kind": "group",
        "cwd": "",
        "auto_relay": true,
        "max_hops": 6,
        "blackboard": "",
        "user_nickname": "",
        "avatar_emoji": "",
        "avatar_color": "",
        "avatar_url": "",
        "admin_enabled": true,
        "admin_agent_id": "ag_1",
        "admin_agent": null,
        "admin_provider": "builtin",
        "admin_model": "",
        "admin_effort": "",
        "source_kind": "",
        "source_session_id": "",
        "workspace_id": "ws_default",
        "pinned": false,
        "paused": false,
        "last_read_msg_id": 0,
        "unread_count": 0,
        "dissolved_at": null,
        "created_at": 0.0,
        "updated_at": 0.0,
        "members": members,
        "message_count": 0,
        "last_message": null
    }))
    .unwrap()
}

fn mk_msg(
    id: i64,
    sender_type: &str,
    sender_id: &str,
    sender_name: &str,
    content: &str,
    meta: Value,
) -> Message {
    Message {
        id,
        room_id: "rm_test".into(),
        sender_type: sender_type.into(),
        sender_id: sender_id.into(),
        sender_name: sender_name.into(),
        content: content.into(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        meta: meta.as_object().cloned().unwrap_or_default(),
        created_at: 0.0,
    }
}

#[test]
fn extract_awaiting_user_tail_keeps_lead_in_and_options_without_body_or_verdict_tag() {
    let body = "\
刚拉上方案、设计、开发、审查几位主骨干把产品心智彻底重盘了一遍，全员完全达成一致。\n\
\n\
- **主屏 A**：首页收件箱\n\
- **主屏 B**：对比决策\n\
\n\
请拍板两个小问题，我立刻直连 Penpot 重绘给你看效果：\n\
1. 同意先画上面这 3 张核心样板主屏验手感吗？（推荐：先出 3 张主屏）\n\
2. 常规项轻提示按第 2 次手动确认后触发，还是第 1 次就弹？\n\
\n\
【结论: NEED_HUMAN】";

    let tail = extract_awaiting_user_tail(body, 160);
    assert!(tail.starts_with("请拍板两个小问题"));
    assert!(tail.contains("1. 同意先画上面这 3 张核心样板主屏验手感吗"));
    assert!(tail.contains("2. 常规项轻提示"));
    assert!(!tail.contains("主屏 A"));
    assert!(!tail.contains("NEED_HUMAN"));
}

#[test]
fn extract_awaiting_user_tail_groups_loose_markdown_numbered_lists() {
    let body = "\
背景分析已完成，下面是待确认项。\n\
\n\
Please confirm:\n\
\n\
1. Start with the 3 core screens?\n\
\n\
2. Enable auto-prompt after the second confirmation?\n\
\n\
[VERDICT: NEED_HUMAN]";

    let tail = extract_awaiting_user_tail(body, 160);
    assert!(tail.starts_with("Please confirm:"));
    assert!(tail.contains("1. Start with the 3 core screens?"));
    assert!(tail.contains("2. Enable auto-prompt after the second confirmation?"));
    assert!(!tail.contains("背景分析已完成"));
    assert!(!tail.contains("NEED_HUMAN"));
}

#[test]
fn detect_hop1_prior_context_flags_awaiting_user_from_meta_or_legacy_content_tag() {
    let members = vec![
        mk_member("ag_2", "方案专家", "planning"),
        mk_member("ag_7", "设计小芳", "creative"),
    ];
    let room = mk_room(&members);

    let conclusion_text = "\
刚拉上方案、设计、开发几位主骨干把产品心智彻底重盘了一遍。\n\
\n\
请拍板两个小问题，我立刻开工：\n\
1. 先出 3 张核心主屏吗？（推荐：先出 3 张主屏）\n\
\n\
【结论: NEED_HUMAN】";

    // Case 1: Persisted `meta.handoff_status = "NEED_HUMAN"`
    let msgs_with_meta = vec![
        mk_msg(
            1,
            "agent",
            "ag_7",
            "设计小芳",
            conclusion_text,
            json!({ "is_huddle_conclusion": true, "handoff_status": "NEED_HUMAN" }),
        ),
        mk_msg(2, "user", "user", "我", "可以先出", json!({})),
    ];
    let ctx1 = detect_hop1_prior_context(&msgs_with_meta, &room, &members, 1, &[]);
    assert_eq!(ctx1.prior_speaker_id, "ag_7");
    assert!(ctx1.prior_awaiting_user);
    assert!(ctx1.prior_awaiting_tail.contains("请拍板两个小问题"));
    assert!(ctx1.prior_awaiting_tail.contains("推荐：先出 3 张主屏"));
    assert!(!ctx1.has_pending_handoff());

    // Case 2: Legacy DB row missing `meta.handoff_status` still detects `【结论: NEED_HUMAN】` structurally
    let msgs_legacy = vec![
        mk_msg(
            1,
            "agent",
            "ag_7",
            "设计小芳",
            conclusion_text,
            json!({ "is_huddle_conclusion": true }),
        ),
        mk_msg(2, "user", "user", "我", "可以先出", json!({})),
    ];
    let ctx2 = detect_hop1_prior_context(&msgs_legacy, &room, &members, 1, &[]);
    assert_eq!(ctx2.prior_speaker_id, "ag_7");
    assert!(ctx2.prior_awaiting_user);
    assert!(ctx2.prior_awaiting_tail.contains("推荐：先出 3 张主屏"));

    // Case 3: Normal non-awaiting reply keeps `prior_awaiting_user = false`
    let msgs_normal = vec![
        mk_msg(
            1,
            "agent",
            "ag_2",
            "方案专家",
            "已给出整体三栏交互架构与权限边界方案。",
            json!({ "summary": "已给出三栏交互架构方案" }),
        ),
        mk_msg(2, "user", "user", "我", "展开说说第二步", json!({})),
    ];
    let ctx3 = detect_hop1_prior_context(&msgs_normal, &room, &members, 1, &[]);
    assert_eq!(ctx3.prior_speaker_id, "ag_2");
    assert!(!ctx3.prior_awaiting_user);
    assert!(ctx3.prior_awaiting_tail.is_empty());
}

#[test]
fn self_led_next_hint_stays_in_awaiting_user_and_tail_pulls_preceding_option_list() {
    let members = vec![
        mk_member("ag_2", "方案专家", "planning"),
        mk_member("ag_7", "设计小芳", "creative"),
    ];
    let room = mk_room(&members);

    // Exact #488 structure: A/B/C bulleted list followed by a short closing call-to-action line,
    // plus a self-led next_hint ("由@设计小芳联动@方案专家...").
    let msg_488 = "\
把填空题变选择题作为头号交互铁律。\n\
\n\
请选择下一步：\n\
- **A（完整收口）**：拉跨角色小群对齐后重绘 v5 样板页；\n\
- **B（最轻快）**：先画 1 张全新非聊天壳主界面；\n\
- **C（继续深挖）**：再聊透一层。\n\
\n\
直接回个字母就行！\n\
\n\
【结论: NEED_HUMAN】";

    let msgs = vec![
        mk_msg(
            488,
            "agent",
            "ag_7",
            "设计小芳",
            msg_488,
            json!({
                "handoff_status": "NEED_HUMAN",
                "next_hint": "待用户选定A/B/C推进方式后，由@设计小芳联动@方案专家收口文档#9(v5)并重绘原型"
            }),
        ),
        mk_msg(489, "user", "user", "我", "先做a吧", json!({})),
    ];

    let ctx = detect_hop1_prior_context(&msgs, &room, &members, 1, &[]);
    assert_eq!(ctx.prior_speaker_id, "ag_7");
    assert!(ctx.prior_awaiting_user);
    // Self-led next_hint must NOT create a fake cross-member `pending_handoff`
    assert!(!ctx.has_pending_handoff());
    // Trailing option list above the short closing CTA line MUST be preserved
    assert!(ctx.prior_awaiting_tail.contains("A（完整收口）"));
    assert!(ctx.prior_awaiting_tail.contains("B（最轻快）"));
    assert!(ctx.prior_awaiting_tail.contains("C（继续深挖）"));

    // Conversely, a genuine cross-member handoff (`ag_2` handing off to `@设计小芳`) STILL populates `pending_handoff`
    let msgs_cross = vec![
        mk_msg(
            280,
            "agent",
            "ag_2",
            "方案专家",
            "请选定路线 A 或 B。\n【结论: NEED_HUMAN】",
            json!({
                "handoff_status": "NEED_HUMAN",
                "next_hint": "待用户选定路线后交@设计小芳细化"
            }),
        ),
        mk_msg(281, "user", "user", "我", "路线B吧", json!({})),
    ];
    let ctx_cross = detect_hop1_prior_context(&msgs_cross, &room, &members, 1, &[]);
    assert_eq!(ctx_cross.prior_speaker_id, "ag_2");
    assert!(ctx_cross.has_pending_handoff());
    assert_eq!(ctx_cross.pending_handoff_ids, vec!["ag_7".to_string()]);
}

#[test]
fn long_non_need_human_reply_with_nested_option_list_exposes_prior_closing_tail() {
    let members = vec![
        mk_member("ag_2", "方案专家", "planning"),
        mk_member("ag_7", "设计小芳", "creative"),
    ];
    let room = mk_room(&members);

    let msg_635 = "\
说得太对了——把「发问题卡」硬架成一个独立大按钮，确实像进茶馆先被塞了一张工单表；后续要支撑多人多团队协作，人和人之间自然顺手的交流入口必须是头等公民。\n\
\n\
### 第 1 步拍板：先定这 3 道单选题\n\
\n\
1. **整体壳层骨架**\n\
   - **A（推荐）**：单一 220px 浅灰左栏 + 1220px 纯白主舞台\n\
   - **B**：保留旧版双层壳\n\
\n\
2. **上半区一级菜单结构**\n\
   - **A（推荐 · 3 项）**：进展 · 消息 · 团队\n\
   - **B（更极简 · 2 项）**：进展 · 消息\n\
\n\
3. **左栏项目怎么摆**\n\
   - **A（推荐）**：直接摊在左栏下半区\n\
   - **B**：折成一个一级菜单\n\
\n\
*(顺带确认一个词：如果偏爱沟通，拍板时顺口说一声就行，比如回 AAA 或 AAA，把消息改叫沟通！)*";

    let msgs = vec![
        mk_msg(
            635,
            "agent",
            "ag_7",
            "设计小芳",
            msg_635,
            json!({ "is_huddle_conclusion": true }),
        ),
        mk_msg(637, "user", "user", "我", "1a；2a；3a", json!({})),
    ];

    let ctx = detect_hop1_prior_context(&msgs, &room, &members, 1, &[]);
    assert_eq!(ctx.prior_speaker_id, "ag_7");
    assert!(!ctx.prior_awaiting_user);
    assert!(ctx.prior_awaiting_tail.is_empty());
    assert!(
        ctx.prior_closing_tail.contains("1. 整体壳层骨架")
            && ctx.prior_closing_tail.contains("2. 上半区一级菜单结构")
            && ctx.prior_closing_tail.contains("3. 左栏项目怎么摆"),
        "closing tail should retain all 3 nested option items: {}",
        ctx.prior_closing_tail
    );
}

#[test]
fn detect_hop1_prior_context_skips_consecutive_unanswered_user_messages_but_honors_pause() {
    let members = vec![
        mk_member("ag_2", "方案专家", "planning"),
        mk_member("ag_7", "设计小芳", "creative"),
    ];
    let room = mk_room(&members);

    // Exact #756 -> #757 -> #759 -> #761 topology: consecutive unanswered user messages
    // must NOT blind Hop-1 routing from seeing `ag_7` as the preceding active speaker.
    let msgs_consecutive = vec![
        mk_msg(
            756,
            "agent",
            "ag_7",
            "设计小芳",
            "已完成定稿原型落图并完成3轮看图精修验收。",
            json!({ "summary": "已完成定稿原型落图并完成3轮看图精修验收" }),
        ),
        mk_msg(757, "user", "user", "我", "这种长条太重了可以做成Toast", json!({})),
        mk_msg(759, "user", "user", "我", "这种长条太重了可以做成Toast", json!({})),
        mk_msg(761, "user", "user", "我", "这种长条太重了可以做成Toast", json!({})),
    ];
    let ctx = detect_hop1_prior_context(&msgs_consecutive, &room, &members, 1, &[]);
    assert_eq!(ctx.prior_speaker_id, "ag_7");
    assert_eq!(ctx.prior_speaker_name, "设计小芳");

    // Explicit `relay_paused` boundary between prior agent and user retries MUST still break cleanly.
    let msgs_paused = vec![
        mk_msg(
            756,
            "agent",
            "ag_7",
            "设计小芳",
            "已完成定稿原型落图。",
            json!({ "summary": "已完成定稿原型落图" }),
        ),
        mk_msg(
            758,
            "system",
            "system",
            "系统",
            "已暂停",
            json!({ "sys_code": "relay_paused" }),
        ),
        mk_msg(759, "user", "user", "我", "第一条", json!({})),
        mk_msg(761, "user", "user", "我", "第二条", json!({})),
    ];
    let ctx_paused = detect_hop1_prior_context(&msgs_paused, &room, &members, 1, &[]);
    assert!(!ctx_paused.has_prior_speaker());
}
