use super::*;

#[test]
fn hop1_intent_rules_expose_orthogonal_axes_only_when_context_present() {
    let roles = ["planning", "review", "execution", "creative"];

    // Prior speaker + pending handoff (zh-CN): includes follow_up first, confirm_handoff, others, broadcast, no_reply (strictly last)
    let rules_zh_handoff =
        build_hop1_intent_rules(&roles, true, true, false, true, PromptLocale::ZhCn);
    assert!(rules_zh_handoff.starts_with("   - \"follow_up\""));
    assert!(rules_zh_handoff.contains("\"confirm_handoff\""));
    assert!(rules_zh_handoff.contains("\"broadcast\""));
    assert!(rules_zh_handoff.contains("\"others\""));
    assert!(rules_zh_handoff.lines().last().unwrap().contains("\"no_reply\""));

    // Multi-step sequential turn (zh-CN): worker roles first, then follow_up, broadcast, no_reply (no `others`)
    let rules_zh_steps =
        build_hop1_intent_rules(&roles, true, false, true, false, PromptLocale::ZhCn);
    assert!(rules_zh_steps.starts_with("   - \"planning\""));
    assert!(rules_zh_steps.contains("\"follow_up\""));
    assert!(!rules_zh_steps.contains("\"others\""));
    assert!(rules_zh_steps.lines().last().unwrap().contains("\"no_reply\""));

    // Fresh room (zh-CN): omits follow_up, confirm_handoff, others
    let rules_zh_fresh =
        build_hop1_intent_rules(&roles, true, false, false, false, PromptLocale::ZhCn);
    assert!(!rules_zh_fresh.contains("\"follow_up\""));
    assert!(!rules_zh_fresh.contains("\"confirm_handoff\""));
    assert!(!rules_zh_fresh.contains("\"others\""));
    assert!(rules_zh_fresh.contains("\"broadcast\""));
    assert!(rules_zh_fresh.lines().last().unwrap().contains("\"no_reply\""));

    // English parity (en-US)
    let rules_en_handoff =
        build_hop1_intent_rules(&roles, true, true, false, true, PromptLocale::EnUs);
    assert!(rules_en_handoff.starts_with("   - \"follow_up\""));
    assert!(rules_en_handoff.contains("\"confirm_handoff\""));
    assert!(rules_en_handoff.contains("\"broadcast\""));
    assert!(rules_en_handoff.contains("\"others\""));
    assert!(rules_en_handoff.lines().last().unwrap().contains("\"no_reply\""));

    let rules_en_steps =
        build_hop1_intent_rules(&roles, true, false, true, false, PromptLocale::EnUs);
    assert!(rules_en_steps.starts_with("   - \"planning\""));
    assert!(rules_en_steps.contains("\"follow_up\""));
    assert!(!rules_en_steps.contains("\"others\""));

    // Without pending handoff, `follow_up` covers picking/confirming prior speaker's options;
    // with pending handoff, `follow_up` stays strictly orthogonal to `confirm_handoff`.
    let rules_zh_await =
        build_hop1_intent_rules(&roles, true, true, false, false, PromptLocale::ZhCn);
    assert!(rules_zh_await.contains("拍板选定其选项/同意推进"));
    assert!(!rules_zh_handoff.contains("拍板选定其选项/同意推进"));

    let rules_en_await =
        build_hop1_intent_rules(&roles, true, true, false, false, PromptLocale::EnUs);
    assert!(rules_en_await.contains("picking their offered option/approving to proceed"));
    assert!(!rules_en_handoff.contains("picking their offered option/approving to proceed"));
}

#[test]
fn format_hop1_prior_block_surfaces_awaiting_user_tail_unless_pending_handoff_exists() {
    let awaiting_self = Hop1PriorContext {
        prior_speaker_id: "ag_7".into(),
        prior_speaker_name: "设计小芳".into(),
        prior_summary: "刚拉上方案、设计几位主骨干重盘产品心智".into(),
        prior_awaiting_user: true,
        prior_awaiting_tail: "请拍板：1. 先画 3 张核心主屏吗？（推荐：先出 3 张）".into(),
        ..Default::default()
    };
    let zh = format_hop1_prior_block(&awaiting_self, PromptLocale::ZhCn);
    assert!(zh.contains("【上轮待用户拍板】ag_7(设计小芳) 正在等你确认：请拍板：1. 先画 3 张核心主屏吗？"));
    assert!(!zh.contains("刚拉上方案"));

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
