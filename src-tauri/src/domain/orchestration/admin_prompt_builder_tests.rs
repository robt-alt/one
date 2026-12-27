use super::*;

#[test]
fn hop1_intent_rules_expose_orthogonal_axes_only_when_context_present() {
    let roles = ["planning", "review", "execution", "creative"];

    // Prior speaker + pending handoff (zh-CN): discourse-scope intents FIRST
    // (`follow_up` -> `confirm_handoff` -> `broadcast` -> `others`) before worker roles, `no_reply` strictly last
    let rules_zh_handoff =
        build_hop1_intent_rules(&roles, true, true, false, true, PromptLocale::ZhCn);
    assert!(rules_zh_handoff.starts_with("   - \"follow_up\""));
    let p_fu = rules_zh_handoff.find("\"follow_up\"").unwrap();
    let p_ch = rules_zh_handoff.find("\"confirm_handoff\"").unwrap();
    let p_bc = rules_zh_handoff.find("\"broadcast\"").unwrap();
    let p_ot = rules_zh_handoff.find("\"others\"").unwrap();
    let p_pl = rules_zh_handoff.find("\"planning\"").unwrap();
    assert!(p_fu < p_ch && p_ch < p_bc && p_bc < p_ot && p_ot < p_pl);
    assert!(rules_zh_handoff.lines().last().unwrap().contains("\"no_reply\""));

    // Multi-step sequential turn (zh-CN): `follow_up` first, then worker roles, then `broadcast`, `no_reply` strictly last (no `others`)
    let rules_zh_steps =
        build_hop1_intent_rules(&roles, true, false, true, false, PromptLocale::ZhCn);
    assert!(rules_zh_steps.starts_with("   - \"follow_up\""));
    assert!(
        rules_zh_steps.find("\"follow_up\"").unwrap()
            < rules_zh_steps.find("\"planning\"").unwrap()
    );
    assert!(
        rules_zh_steps.find("\"creative\"").unwrap()
            < rules_zh_steps.find("\"broadcast\"").unwrap()
    );
    assert!(
        rules_zh_steps.find("\"broadcast\"").unwrap()
            < rules_zh_steps.find("\"no_reply\"").unwrap()
    );
    assert!(!rules_zh_steps.contains("\"others\""));
    assert!(rules_zh_steps.lines().last().unwrap().contains("\"no_reply\""));

    // Fresh room (zh-CN): omits follow_up, confirm_handoff, others; worker roles before `broadcast` -> `no_reply`
    let rules_zh_fresh =
        build_hop1_intent_rules(&roles, true, false, false, false, PromptLocale::ZhCn);
    assert!(!rules_zh_fresh.contains("\"follow_up\""));
    assert!(!rules_zh_fresh.contains("\"confirm_handoff\""));
    assert!(!rules_zh_fresh.contains("\"others\""));
    assert!(rules_zh_fresh.starts_with("   - \"planning\""));
    assert!(
        rules_zh_fresh.find("\"creative\"").unwrap()
            < rules_zh_fresh.find("\"broadcast\"").unwrap()
    );
    assert!(rules_zh_fresh.lines().last().unwrap().contains("\"no_reply\""));

    // English parity (en-US)
    let rules_en_handoff =
        build_hop1_intent_rules(&roles, true, true, false, true, PromptLocale::EnUs);
    assert!(rules_en_handoff.starts_with("   - \"follow_up\""));
    assert!(
        rules_en_handoff.find("\"confirm_handoff\"").unwrap()
            < rules_en_handoff.find("\"planning\"").unwrap()
    );
    assert!(
        rules_en_handoff.find("\"others\"").unwrap()
            < rules_en_handoff.find("\"planning\"").unwrap()
    );
    assert!(rules_en_handoff.lines().last().unwrap().contains("\"no_reply\""));

    let rules_en_steps =
        build_hop1_intent_rules(&roles, true, false, true, false, PromptLocale::EnUs);
    assert!(rules_en_steps.starts_with("   - \"follow_up\""));
    assert!(
        rules_en_steps.find("\"follow_up\"").unwrap()
            < rules_en_steps.find("\"planning\"").unwrap()
    );
    assert!(
        rules_en_steps.find("\"creative\"").unwrap()
            < rules_en_steps.find("\"broadcast\"").unwrap()
    );
    assert!(!rules_en_steps.contains("\"others\""));

    // Without pending handoff, `follow_up` covers agreeing/confirming/picking options;
    // with pending handoff, `follow_up` stays strictly orthogonal to `confirm_handoff`.
    let rules_zh_await =
        build_hop1_intent_rules(&roles, true, true, false, false, PromptLocale::ZhCn);
    assert!(rules_zh_await.contains("同意、确认、选选项"));
    assert!(!rules_zh_handoff.contains("同意、确认、选选项"));

    let rules_en_await =
        build_hop1_intent_rules(&roles, true, true, false, false, PromptLocale::EnUs);
    assert!(rules_en_await.contains("agreeing, confirming, picking an option"));
    assert!(!rules_en_handoff.contains("agreeing, confirming, picking an option"));
}

#[test]
fn format_hop1_prior_block_surfaces_awaiting_user_tail_unless_pending_handoff_exists() {
    let awaiting_self = Hop1PriorContext {
        prior_speaker_id: "ag_7".into(),
        prior_speaker_name: "设计小芳".into(),
        prior_summary: "刚拉上方案、设计几位主骨干重盘产品心智".into(),
        prior_awaiting_user: true,
        prior_awaiting_tail: "请拍板两个小问题：1. 先画 3 张核心主屏吗？（推荐：先出 3 张）".into(),
        ..Default::default()
    };
    let zh = format_hop1_prior_block(&awaiting_self, PromptLocale::ZhCn);
    assert!(zh.contains("【上轮待用户拍板】ag_7(设计小芳) 正在等你确认：请拍板两个小问题：1. 先画 3 张核心主屏吗？"));
    assert!(!zh.contains("刚拉上方案"));
    assert!(zh.ends_with('\n') && !zh.ends_with("\n\n"));

    let en = format_hop1_prior_block(&awaiting_self, PromptLocale::EnUs);
    assert!(en.contains("[Awaiting User Decision] ag_7(设计小芳) is waiting for your confirmation:"));

    // When a distinct cross-member `pending_handoff` exists, keep `[Prior Speaker]` + `[Pending Handoff]` separate.
    let awaiting_handoff = Hop1PriorContext {
        prior_speaker_id: "ag_2".into(),
        prior_speaker_name: "方案专家".into(),
        prior_summary: "已给出方案 A/B 对比".into(),
        prior_awaiting_user: true,
        prior_awaiting_tail: "请选定方案 A 或 B".into(),
        pending_handoff_ids: vec!["ag_4".into()],
        pending_handoff_names: vec!["开发专家".into()],
        pending_handoff_hint: "选定后交 @开发专家 落地".into(),
        ..Default::default()
    };
    let zh_ho = format_hop1_prior_block(&awaiting_handoff, PromptLocale::ZhCn);
    assert!(zh_ho.contains("【上轮发言者】ag_2(方案专家)：已给出方案 A/B 对比"));
    assert!(zh_ho.contains("【待确认交接建议】ag_4(开发专家)"));
    assert!(!zh_ho.contains("【上轮待用户拍板】"));

    // Long non-NEED_HUMAN reply with a closing tail exposes `｜末尾：` so small routers see trailing options.
    let long_prior = Hop1PriorContext {
        prior_speaker_id: "ag_7".into(),
        prior_speaker_name: "设计小芳".into(),
        prior_summary: "把发问题卡收成对话里的结构化形态".into(),
        prior_closing_tail: "第 1 步拍板 1. 整体壳层骨架 A/B 2. 一级菜单 A/B 3. 左栏项目 A/B".into(),
        ..Default::default()
    };
    let zh_long = format_hop1_prior_block(&long_prior, PromptLocale::ZhCn);
    assert!(zh_long.contains("【上轮发言者】ag_7(设计小芳)：把发问题卡收成对话里的结构化形态｜末尾：第 1 步拍板"));
}

#[test]
fn hop1_user_templates_place_roster_before_prior_speaker_adjacent_to_current_user_message() {
    let prior = Hop1PriorContext {
        prior_speaker_id: "ag_7".into(),
        prior_speaker_name: "设计小芳".into(),
        prior_summary: "已发起工单绘制 v8.1 进展看板双图".into(),
        ..Default::default()
    };
    for (locale, id, roster_key, roster_hdr, prior_hdr, msg_hdr) in [
        (
            PromptLocale::ZhCn,
            PromptId::AdminLocalHop1User,
            "roster",
            "【候选成员（用 key 选择）】",
            "【上轮发言者】ag_7(设计小芳)",
            "【当前用户消息】可以",
        ),
        (
            PromptLocale::EnUs,
            PromptId::AdminLocalHop1User,
            "roster",
            "[Candidates (pick by key)]",
            "[Prior Speaker] ag_7(设计小芳)",
            "[Current User Message] ok",
        ),
        (
            PromptLocale::ZhCn,
            PromptId::AdminCoarseHop1User,
            "role_summary",
            "【本群职责分工摘要】",
            "【上轮发言者】ag_7(设计小芳)",
            "【当前用户消息】可以",
        ),
        (
            PromptLocale::EnUs,
            PromptId::AdminCoarseHop1User,
            "role_summary",
            "[Available Roles Summary]",
            "[Prior Speaker] ag_7(设计小芳)",
            "[Current User Message] ok",
        ),
    ] {
        let hist = format_hop1_prior_block(&prior, locale);
        let root_text = if locale == PromptLocale::ZhCn { "可以" } else { "ok" };
        let rendered = render_template(
            id,
            locale,
            &[
                ("history_block", &hist),
                (roster_key, "- ag_2 | planning"),
                ("extra_blocks", ""),
                ("root_text", root_text),
            ],
        );
        let p_roster = rendered.find(roster_hdr).expect("roster header missing");
        let p_prior = rendered.find(prior_hdr).expect("prior header missing");
        let p_msg = rendered.find(msg_hdr).expect("current user message missing");
        assert!(
            p_roster < p_prior && p_prior < p_msg,
            "expected roster < prior < user_msg in {id:?} ({locale:?}):\n{rendered}"
        );
        assert!(
            rendered.contains(&format!("{hist}{msg_hdr}")),
            "prior speaker block should sit directly adjacent to current user message:\n{rendered}"
        );
    }
}

#[test]
fn user_attachment_metadata_formats_cleanly_and_survives_long_message_compaction() {
    let img = Attachment {
        name: "image.png".into(),
        path: "/tmp/image.png".into(),
        url: "uploads/image.png".into(),
        mime: "image/png".into(),
        size: 12345,
    };
    let log_file = Attachment {
        name: "server_crash.log".into(),
        path: "/tmp/server_crash.log".into(),
        url: "uploads/server_crash.log".into(),
        mime: "text/plain".into(),
        size: 800,
    };

    // Text + image (zh-CN & en-US)
    assert_eq!(
        format_user_message_for_admin("这种长条太重了可以做成Toast", &[img.clone()], PromptLocale::ZhCn),
        "这种长条太重了可以做成Toast [附带1张图片]"
    );
    assert_eq!(
        format_user_message_for_admin("Make this banner a toast", &[img.clone()], PromptLocale::EnUs),
        "Make this banner a toast [Attached 1 image]"
    );

    // Bare image with empty text is no longer blank for Group Admin
    assert_eq!(
        format_user_message_for_admin("   ", &[img.clone()], PromptLocale::ZhCn),
        "[附带1张图片]"
    );

    // Non-image file & mixed attachments
    assert_eq!(
        format_user_message_for_admin("查下报错", &[log_file.clone()], PromptLocale::ZhCn),
        "查下报错 [附带文件: server_crash.log]"
    );
    assert_eq!(
        format_user_message_for_admin("看下这两份", &[img.clone(), log_file.clone()], PromptLocale::ZhCn),
        "看下这两份 [附带1张图片、1个文件: server_crash.log]"
    );

    // Long user message (> head + tail budget) compacts prose while preserving trailing attachment tag
    let long_body = "这".repeat(400);
    let combined = format_user_message_for_admin(&long_body, &[img], PromptLocale::ZhCn);
    let compacted = compact_root_for_admin(&combined, 160, 100);
    assert!(compacted.ends_with("[附带1张图片]"), "got: {compacted}");
    assert!(compacted.contains(" … "), "long prose should be compacted: {compacted}");
    assert!(compacted.chars().count() < 280, "len={}", compacted.chars().count());
}
