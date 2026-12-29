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

    // 3. Strict follow_up vs confirm_handoff orthogonality (#281): even if `agents` picks up the
    //    adjacent pending-handoff key, an explicit `follow_up` intent stays faithfully on prior speaker.
    let dec_fu_stays = run_hop1(
        &room,
        &members,
        r#"{"intent":"follow_up","agents":["ag_7"]}"#,
        "按照你的b感觉和现在的harness的交互是不是一样了",
        &prior_plan_with_design_handoff,
    );
    assert_eq!(dec_fu_stays.next_ids, vec!["ag_2".to_string()]);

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

    // Multi-named SVO cross-field conflict reconciliation: user names both 审核专家 (review)
    // and 方案专家 (planning), model sets `intent=review` but accidentally picks object `ag_2` ->
    // deterministic metadata reconciliation selects the literally named `review` member (`ag_3`).
    let dec_svo_reconcile = run_hop1(
        &room,
        &members,
        r#"{"intent":"review","agents":["ag_2"]}"#,
        "审核专家看看方案专家写的架构图有没有问题",
        &Hop1PriorContext::default(),
    );
    assert_eq!(dec_svo_reconcile.next_ids, vec!["ag_3".to_string()]);

    // Single-named cross-role ask is NEVER overridden by intent (only one member named in text)
    let dec_single_cross = run_hop1(
        &room,
        &members,
        r#"{"intent":"planning","agents":["ag_9"]}"#,
        "开心果聊聊这个方案你怎么看",
        &Hop1PriorContext::default(),
    );
    assert_eq!(dec_single_cross.next_ids, vec!["ag_9".to_string()]);

    // Pending multi-member handoff via explicit `confirm_handoff` preserves lead-first order
    let prior_design_lead_handoff = Hop1PriorContext {
        prior_speaker_id: "ag_4".into(),
        prior_speaker_name: "开发老王".into(),
        prior_summary: "完成后端接口调研".into(),
        pending_handoff_ids: vec!["ag_7".into(), "ag_2".into()],
        pending_handoff_names: vec!["设计小芳".into(), "方案专家".into()],
        pending_handoff_hint: "由@设计小芳联动@方案专家重构".into(),
        ..Default::default()
    };
    let dec_lead_order = run_hop1(
        &room,
        &members,
        r#"{"intent":"confirm_handoff","agents":["ag_2","ag_7"]}"#,
        "可以，按这个交接推进吧",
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

    // 8. Pure zero-wordlist `no_reply` is honored directly when `agents` is empty,
    //    while contradictory `no_reply` + grounded literal named addressee rescues the named member
    let dec_stop = run_hop1(
        &room,
        &members,
        r#"{"intent":"no_reply","agents":[]}"#,
        "收到，谢谢",
        &prior_plan_with_design_handoff,
    );
    assert!(dec_stop.next_ids.is_empty() && dec_stop.done);

    let dec_neg_named = run_hop1(
        &room,
        &members,
        r#"{"intent":"no_reply","agents":["ag_2"]}"#,
        "不要让开心果插嘴，方案专家说下看法",
        &Hop1PriorContext::default(),
    );
    assert_eq!(dec_neg_named.next_ids, vec!["ag_2".to_string()]);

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

#[test]
fn shadowed_non_lead_is_temporarily_retained_for_direct_need_human_followup_and_exits_afterward() {
    use crate::domain::message::Message;
    use crate::domain::orchestration::routing_rules::{
        detect_active_hop1_prior_speaker_id, detect_hop1_prior_context,
    };
    use serde_json::Map;

    let mut design_lead = mk_member("ag_7", "设计小芳", "creative");
    design_lead.is_role_lead = true;
    let mut design_cc = mk_member("ag_10", "设计师cc", "creative");
    design_cc.is_role_lead = false;
    let mut rev_lead = mk_member("ag_3", "审核专家", "review");
    rev_lead.is_role_lead = true;
    let mut dev_lead = mk_member("ag_4", "开发专家", "execution");
    dev_lead.is_role_lead = true;

    let room = mk_room(&[
        design_lead.clone(),
        design_cc.clone(),
        rev_lead.clone(),
        dev_lead.clone(),
    ]);

    let mk_msg = |id: i64, stype: &str, sid: &str, sname: &str, content: &str, meta: Map<String, Value>| Message {
        id,
        room_id: "r1".into(),
        sender_type: stype.into(),
        sender_id: sid.into(),
        sender_name: sname.into(),
        content: content.into(),
        attachments: vec![],
        mentions: vec![],
        meta,
        created_at: id as f64,
    };

    // 1. User @设计师cc -> 设计师cc asks NEED_HUMAN -> User replies "按照b" without @
    let mut cc_meta = Map::new();
    cc_meta.insert("handoff_status".into(), json!("NEED_HUMAN"));
    cc_meta.insert("summary".into(), json!("给出 A/B 两种分歧对照方案待拍板"));
    let msgs_reply_to_cc = vec![
        mk_msg(588, "user", "user", "我", "@设计师cc 能不能做成 diff", Map::new()),
        mk_msg(589, "agent", "ag_10", "设计师cc", "需要你拍板：\n1. 用哪种形式？（B）\n【结论: NEED_HUMAN】", cc_meta),
        mk_msg(590, "user", "user", "我", "按照b", Map::new()),
    ];

    let active_prior = detect_active_hop1_prior_speaker_id(
        &msgs_reply_to_cc,
        &room,
        &HashSet::new(),
        1,
        &[],
        &[],
    );
    assert_eq!(active_prior.as_deref(), Some("ag_10"));

    let AdminPreOutcome::Proceed(ctx) = run_admin_pre_pipeline(&AdminPreInput {
        room: &room,
        last_speakers: &[],
        reroute_hints: &[],
        excluded_ids: &HashSet::new(),
        active_prior_speaker_id: active_prior.as_deref(),
        hop: 1,
        session_id: "",
    }) else {
        panic!("expected Proceed");
    };
    let cand_ids: Vec<&str> = ctx.candidates.iter().map(|m| m.agent.id.as_str()).collect();
    assert!(cand_ids.contains(&"ag_10"), "active non-lead must be retained on Hop 1: {cand_ids:?}");
    assert!(cand_ids.contains(&"ag_7") && cand_ids.contains(&"ag_3") && cand_ids.contains(&"ag_4"));

    // Prior context is preserved with ag_10 awaiting user confirmation -> follow_up routes straight to ag_10!
    let prior_ctx = detect_hop1_prior_context(&msgs_reply_to_cc, &room, &ctx.all_eligible, 1, &[]);
    assert_eq!(prior_ctx.prior_speaker_id, "ag_10");
    assert!(prior_ctx.prior_awaiting_user);

    let dec_followup = run_hop1(
        &room,
        &ctx.all_eligible,
        r#"{"intent":"follow_up","agents":["审核专家"]}"#,
        "按照b",
        &prior_ctx,
    );
    assert_eq!(dec_followup.next_ids, vec!["ag_10".to_string()]);

    // Even while ag_10 is temporarily in Hop-1 pool, broadcast & empty-agent creative intent wake Role Leads only
    let dec_bcast = run_hop1(
        &room,
        &ctx.all_eligible,
        r#"{"intent":"broadcast","agents":[]}"#,
        "大家怎么看",
        &prior_ctx,
    );
    assert!(!dec_bcast.next_ids.contains(&"ag_10".to_string()), "broadcast must not wake shadowed non-lead");

    let dec_new_creative = run_hop1(
        &room,
        &ctx.all_eligible,
        r#"{"intent":"creative","agents":[]}"#,
        "另起一个全新登录页设计",
        &prior_ctx,
    );
    assert_eq!(dec_new_creative.next_ids, vec!["ag_7".to_string()]);

    // 2. Automatically exits on Hop 2+ relay
    let active_hop2 = detect_active_hop1_prior_speaker_id(
        &msgs_reply_to_cc,
        &room,
        &HashSet::new(),
        2,
        &["设计师cc".into()],
        &[],
    );
    assert_eq!(active_hop2, None);
    let AdminPreOutcome::Proceed(ctx_hop2) = run_admin_pre_pipeline(&AdminPreInput {
        room: &room,
        last_speakers: &["设计师cc".into()],
        reroute_hints: &[],
        excluded_ids: &HashSet::new(),
        active_prior_speaker_id: Some("ag_10"),
        hop: 2,
        session_id: "",
    }) else {
        panic!("expected Proceed");
    };
    assert!(
        ctx_hop2.candidates.iter().all(|m| m.agent.id != "ag_10"),
        "non-lead must exit candidate pool on Hop 2+"
    );

    // 3. Automatically exits once another speaker (e.g. 开发专家) speaks
    let mut msgs_after_dev = msgs_reply_to_cc;
    msgs_after_dev.push(mk_msg(591, "agent", "ag_4", "开发专家", "表结构已确认", Map::new()));
    msgs_after_dev.push(mk_msg(592, "user", "user", "我", "继续", Map::new()));
    let active_after_dev = detect_active_hop1_prior_speaker_id(
        &msgs_after_dev,
        &room,
        &HashSet::new(),
        1,
        &[],
        &[],
    );
    assert_eq!(active_after_dev.as_deref(), Some("ag_4"));
    let AdminPreOutcome::Proceed(ctx_after_dev) = run_admin_pre_pipeline(&AdminPreInput {
        room: &room,
        last_speakers: &[],
        reroute_hints: &[],
        excluded_ids: &HashSet::new(),
        active_prior_speaker_id: active_after_dev.as_deref(),
        hop: 1,
        session_id: "",
    }) else {
        panic!("expected Proceed");
    };
    assert!(
        ctx_after_dev.candidates.iter().all(|m| m.agent.id != "ag_10"),
        "non-lead must exit candidate pool once another member spoke"
    );
}

#[test]
fn chief_single_entry_guard_never_drops_hop1_and_collapses_unsolicited_broadcast() {
    use crate::domain::orchestration::routing_pipeline::{
        evaluate_ingress_routing, IngressAction, IngressContext,
    };

    let mut plan_lead = mk_member("ag_2", "方案专家", "planning");
    plan_lead.is_role_lead = true;
    let mut rev_lead = mk_member("ag_3", "审核专家", "review");
    rev_lead.is_role_lead = true;
    let mut dev_lead = mk_member("ag_4", "开发专家", "execution");
    dev_lead.is_role_lead = true;
    let mut design_lead = mk_member("ag_7", "设计小芳", "creative");
    design_lead.is_role_lead = true;
    let members = vec![plan_lead, rev_lead, dev_lead, design_lead];

    let mut chief_room = mk_room(&members);
    chief_room.chat_mode = "chief".to_string();
    let empty_prior = Hop1PriorContext::default();

    // 1. Fresh Chief chat short/ambiguous input ("怒") returning `no_reply` must rescue to planning lead
    let dec_short = run_hop1(
        &chief_room,
        &members,
        r#"{"intent":"no_reply","agents":[]}"#,
        "怒",
        &empty_prior,
    );
    assert_eq!(dec_short.next_ids, vec!["ag_2".to_string()]);
    assert!(!dec_short.done);
    assert_eq!(dec_short.matched_rule, "ChiefSingleEntryGuardRule");

    // 2. Fresh Chief chat greeting ("你好") returning `broadcast` collapses 4-way fan-out to single lead
    let dec_hello = run_hop1(
        &chief_room,
        &members,
        r#"{"intent":"broadcast","agents":["ag_2","ag_3","ag_4","ag_7"]}"#,
        "你好",
        &empty_prior,
    );
    assert_eq!(dec_hello.next_ids, vec!["ag_2".to_string()]);
    assert!(!dec_hello.done);
    assert_eq!(dec_hello.matched_rule, "ChiefSingleEntryGuardRule");

    // 3. Explicit specialist match in Chief mode stays untouched
    let dec_bug = run_hop1(
        &chief_room,
        &members,
        r#"{"intent":"execution","agents":["ag_4"]}"#,
        "帮我修一下登录接口 500 报错",
        &empty_prior,
    );
    assert_eq!(dec_bug.next_ids, vec!["ag_4".to_string()]);
    assert_ne!(dec_bug.matched_rule, "ChiefSingleEntryGuardRule");

    // 4. Ongoing Chief chat (`prior_speaker = ag_4`) returning `no_reply` keeps continuity with `ag_4`
    let prior_dev = Hop1PriorContext {
        prior_speaker_id: "ag_4".into(),
        prior_speaker_name: "开发专家".into(),
        prior_summary: "已修复登录接口空指针".into(),
        ..Default::default()
    };
    let dec_thanks = run_hop1(
        &chief_room,
        &members,
        r#"{"intent":"no_reply","agents":[]}"#,
        "收到，谢谢",
        &prior_dev,
    );
    assert_eq!(dec_thanks.next_ids, vec!["ag_4".to_string()]);
    assert!(!dec_thanks.done);

    // 5. Hop 2 `done: true` in Chief mode is NEVER overridden (must terminate relay cleanly)
    let mut dec_hop2 = AdminDecision {
        done: true,
        ..Default::default()
    };
    let mut trace_hop2 = RoutingTrace::default();
    run_admin_post_pipeline(
        &AdminPostInput {
            room: &chief_room,
            round_root_text: "怒",
            last_speakers: &["方案专家".to_string()],
            prior_ctx: &empty_prior,
            wave_hints: &[],
            reroute_hints: &[],
            required_ids: &[],
            all_eligible: &members,
            hop: 2,
            last_handoff_status: "",
            trace_nodes: &[],
            locale: PromptLocale::ZhCn,
        },
        &mut dec_hop2,
        &mut trace_hop2,
    );
    assert!(dec_hop2.next_ids.is_empty());
    assert!(dec_hop2.done);

    // 6. Real provider errors in Chief mode are NEVER masked by fallback
    let mut dec_err = AdminDecision {
        done: true,
        raw_error: "sidecar unreachable".to_string(),
        reason: "管理员调用失败".to_string(),
        ..Default::default()
    };
    let mut trace_err = RoutingTrace::default();
    run_admin_post_pipeline(
        &AdminPostInput {
            room: &chief_room,
            round_root_text: "怒",
            last_speakers: &[],
            prior_ctx: &empty_prior,
            wave_hints: &[],
            reroute_hints: &[],
            required_ids: &[],
            all_eligible: &members,
            hop: 1,
            last_handoff_status: "",
            trace_nodes: &[],
            locale: PromptLocale::ZhCn,
        },
        &mut dec_err,
        &mut trace_err,
    );
    assert!(dec_err.next_ids.is_empty());
    assert_eq!(dec_err.raw_error, "sidecar unreachable");

    // 7. Empty-roster Chief room produces visible intervention notice instead of silent done
    let mut empty_chief = mk_room(&[]);
    empty_chief.chat_mode = "chief".to_string();
    let AdminPreOutcome::Handled(empty_dec) = run_admin_pre_pipeline(&AdminPreInput {
        room: &empty_chief,
        last_speakers: &[],
        reroute_hints: &[],
        excluded_ids: &HashSet::new(),
        active_prior_speaker_id: None,
        hop: 1,
        session_id: "",
    }) else {
        panic!("expected Handled");
    };
    assert!(empty_dec.intervene);
    assert_eq!(empty_dec.notice_code, "admin_no_candidate_chief");

    // 8. Chief room with `admin_enabled = false` falls back directly to planning lead on ingress
    let mut no_admin_chief = chief_room.clone();
    no_admin_chief.admin_enabled = false;
    let ingress = evaluate_ingress_routing(&IngressContext {
        room: &no_admin_chief,
        content: "怒",
        explicit_mentions: &[],
        trigger_all: false,
    });
    assert_eq!(
        ingress.action,
        IngressAction::Dispatch {
            target_ids: vec!["ag_2".to_string()],
            admin_managed: false,
        }
    );

    // 9. Normal group chat (`chat_mode == "group"`) preserves existing `no_reply` & `broadcast`
    let group_room = mk_room(&members);
    let group_no_reply = run_hop1(
        &group_room,
        &members,
        r#"{"intent":"no_reply","agents":[]}"#,
        "先这样，不用回复",
        &empty_prior,
    );
    assert!(group_no_reply.next_ids.is_empty() && group_no_reply.done);
    let group_bcast = run_hop1(
        &group_room,
        &members,
        r#"{"intent":"broadcast","agents":["ag_2","ag_3","ag_4","ag_7"]}"#,
        "大家好",
        &empty_prior,
    );
    assert_eq!(group_bcast.next_ids.len(), 4);
}
