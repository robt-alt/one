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
}
