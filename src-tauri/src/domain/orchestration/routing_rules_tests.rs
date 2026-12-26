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
