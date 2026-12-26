use super::*;
use crate::domain::orchestration::routing_rules::{extract_json_object, parse_admin_decision};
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
        "id": "r1",
        "name": "测试群",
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

fn run_hop1(
    room: &Room,
    members: &[RoomMember],
    raw_json: &str,
    root_text: &str,
    prior_ctx: &Hop1PriorContext,
) -> AdminDecision {
    let payload = extract_json_object(raw_json).unwrap();
    let mut dec = parse_admin_decision(&payload, members, String::new(), false);
    let mut trace = RoutingTrace::default();
    run_admin_post_pipeline(
        &AdminPostInput {
            room,
            round_root_text: root_text,
            last_speakers: &[],
            prior_ctx,
            wave_hints: &[],
            reroute_hints: &[],
            required_ids: &[],
            all_eligible: members,
            hop: 1,
            last_handoff_status: "",
            trace_nodes: &[],
            locale: PromptLocale::ZhCn,
        },
        &mut dec,
        &mut trace,
    );
    dec
}

#[test]
fn literal_metadata_name_matching_handles_cjk_suffixes_and_ascii_word_boundaries() {
    let zh_members = vec![
        mk_member("ag_2", "方案专家", "planning"),
        mk_member("ag_3", "审核专家", "review"),
        mk_member("ag_4", "开发专家", "execution"),
        mk_member("ag_5", "开发老王", "execution"),
    ];
    // Unique CJK 2-char suffix ("老王") matches 开发老王; ambiguous ("专家") or role noun ("方案") does not
    assert!(member_literally_named_in_text(&zh_members[3], &zh_members, "老王对方有没有给我接口档案"));
    assert!(!member_literally_named_in_text(&zh_members[0], &zh_members, "挑挑这个方案的漏洞"));
    assert!(!member_literally_named_in_text(&zh_members[0], &zh_members, "专家帮忙看下"));

    // Single-word ASCII names must require whole-word match (never slice "er" into "everyone"!)
    let en_members = vec![
        mk_member("ag_2", "Architect", "planning"),
        mk_member("ag_3", "Reviewer", "review"),
        mk_member("ag_4", "Dev Alex", "execution"),
        mk_member("ag_7", "Designer Mia", "creative"),
    ];
    assert!(!member_literally_named_in_text(&en_members[1], &en_members, "Good morning everyone, ready?"));
    assert!(member_literally_named_in_text(&en_members[2], &en_members, "Alex, did the build finish cleanly?"));
    assert!(!member_literally_named_in_text(&en_members[2], &en_members, "The alexander theorem applies"));
    assert!(member_literally_named_in_text(&en_members[3], &en_members, "Mia please polish this button"));
}

#[test]
fn zero_wordlist_intent_resolution_covers_all_orthogonal_intents_and_regressions() {
    let members = vec![
        mk_member("ag_2", "方案专家", "planning"),
        mk_member("ag_7", "设计小芳", "creative"),
        mk_member("ag_4", "开发老王", "execution"),
        mk_member("ag_3", "审核专家", "review"),
        mk_member("ag_9", "开心果", "companion"),
    ];
    let room = mk_room(&members);

    let prior_plan_with_design_handoff = Hop1PriorContext {
        prior_speaker_id: "ag_2".into(),
        prior_speaker_name: "方案专家".into(),
        prior_summary: "推荐路线B，待用户拍板".into(),
        pending_handoff_ids: vec!["ag_7".into()],
        pending_handoff_names: vec!["设计小芳".into()],
        pending_handoff_hint: "待用户选定路线后交@设计小芳细化".into(),
        ..Default::default()
    };

    // 1. #281 regression: questioning Route B -> `follow_up` stays strictly on prior speaker `ag_2` (NOT `ag_7`)
    let dec_q = run_hop1(
        &room,
        &members,
        r#"{"intent":"follow_up","agents":["ag_2"]}"#,
        "按照你的b感觉和现在的harness的交互是不是一样了",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_q.next_ids, vec!["ag_2".to_string()]);

    // 2. #280 confirmation: explicit approval -> `confirm_handoff` hands off cleanly to `ag_7`
    let dec_confirm = run_hop1(
        &room,
        &members,
        r#"{"intent":"confirm_handoff","agents":[]}"#,
        "主形态就选路线B，可以推进了",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_confirm.next_ids, vec!["ag_7".to_string()]);

    // 3. Follow-up where model points directly at pending handoff target (e.g. "go语言吧") honors handoff
    let dec_fu_handoff = run_hop1(
        &room,
        &members,
        r#"{"intent":"follow_up","agents":["ag_7"]}"#,
        "路线B吧",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_fu_handoff.next_ids, vec!["ag_7".to_string()]);

    // 4. #273 regression: follow_up with spilled multi-agent keys clamps back to 1-on-1 prior speaker
    let dec_spill = run_hop1(
        &room,
        &members,
        r#"{"intent":"follow_up","agents":["ag_2","ag_7","ag_4","ag_3"]}"#,
        "我后面可能还要加一个观测层",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_spill.next_ids, vec!["ag_2".to_string()]);

    // 5. Role spill trim: `execution` with wrong/extra keys trims cleanly to `ag_4`
    let dec_exec = run_hop1(
        &room,
        &members,
        r#"{"intent":"execution","agents":["ag_2","ag_4","ag_3"]}"#,
        "帮我把登录接口 500 报错那个 bug 修一下",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_exec.next_ids, vec!["ag_4".to_string()]);

    // 6. Grounded literal named members (single nickname + multi-member) beat mismatched intent
    let dec_nick = run_hop1(
        &room,
        &members,
        r#"{"intent":"planning","agents":["ag_4"]}"#,
        "老王对方有没有给我接口档案",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_nick.next_ids, vec!["ag_4".to_string()]);

    let dec_multi = run_hop1(
        &room,
        &members,
        r#"{"intent":"planning","agents":["ag_2","ag_3"]}"#,
        "方案专家和审核专家一起评估下这个需求",
        &Hop1PriorContext::default(),
    );
    assert_eq!(dec_multi.next_ids, vec!["ag_2".to_string(), "ag_3".to_string()]);

    // Reversed user order puts the first-named specialist first as sequential lead
    let dec_multi_rev = run_hop1(
        &room,
        &members,
        r#"{"intent":"planning","agents":["ag_2","ag_7"]}"#,
        "让设计小芳和方案专家一起碰撞一下这个范式",
        &Hop1PriorContext::default(),
    );
    assert_eq!(dec_multi_rev.next_ids, vec!["ag_7".to_string(), "ag_2".to_string()]);

    // Pending multi-member handoff preserves lead-first order even when model outputs roster order
    let prior_design_lead_handoff = Hop1PriorContext {
        prior_speaker_id: "ag_7".into(),
        prior_speaker_name: "设计小芳".into(),
        prior_summary: "拆解传统IM死穴".into(),
        pending_handoff_ids: vec!["ag_7".into(), "ag_2".into()],
        pending_handoff_names: vec!["设计小芳".into(), "方案专家".into()],
        pending_handoff_hint: "由@设计小芳联动@方案专家重构".into(),
        ..Default::default()
    };
    let dec_lead_order = run_hop1(
        &room,
        &members,
        r#"{"intent":"follow_up","agents":["ag_2","ag_7"]}"#,
        "我觉得有一点你说的很对，ai-ai拓扑更无损",
        &prior_design_lead_handoff,
    );
    assert_eq!(
        dec_lead_order.next_ids,
        vec!["ag_7".to_string(), "ag_2".to_string()]
    );

    // 7. Broadcast fills all eligible members; Others excludes prior speaker & companion
    let dec_bcast = run_hop1(
        &room,
        &members,
        r#"{"intent":"broadcast","agents":[]}"#,
        "早安各位，今天都开工了吗",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_bcast.next_ids.len(), 5);

    let dec_others = run_hop1(
        &room,
        &members,
        r#"{"intent":"others","agents":[]}"#,
        "你们其他人对这个方案有不同意见吗",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(
        dec_others.next_ids,
        vec!["ag_7".to_string(), "ag_4".to_string(), "ag_3".to_string()]
    );

    // 8. Pure zero-wordlist `no_reply` is honored directly without resurrecting via keyword lists
    let dec_stop = run_hop1(
        &room,
        &members,
        r#"{"intent":"no_reply","agents":[]}"#,
        "收到，谢谢",
        &prior_plan_with_design_handoff,
    );
    assert!(dec_stop.next_ids.is_empty() && dec_stop.done);

    // 9. Strong non-schema CLI admin (`declared_intent == ""`) on Hop 1 is NEVER overridden
    let dec_cli = run_hop1(
        &room,
        &members,
        r#"{"next":["审核专家"],"done":false,"intervene":false,"notice":"","reason":"review"}"#,
        "先看看风险",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_cli.next_ids, vec!["ag_3".to_string()]);
    assert_ne!(dec_cli.matched_rule, "IntentResolutionGuardRule");
}
