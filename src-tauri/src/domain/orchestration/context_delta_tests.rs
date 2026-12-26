use super::*;

#[test]
fn delta_skips_unchanged_sections_on_resume_and_reinjects_only_changes() {
    let v1 = ContextFingerprints {
        roster: fingerprint_text("群A|老大|开发|冷静|@方案、@开发"),
        blackboard: fingerprint_text("规则 A"),
        active_goal: fingerprint_text("书库同步脚本"),
        docs_toc: fingerprint_text("Doc #1 v1"),
        room_docs: fingerprint_text("RoomDoc #1 v1"),
        memories: fingerprint_text("经验 1"),
        skills: String::new(),
        milestones: String::new(),
        topics: fingerprint_text("#1|read|4|接口规范"),
    };

    // Fresh turn includes all non-empty sections without "updated" markers
    let fresh = compute_context_delta(&ContextFingerprints::default(), &v1, false);
    assert!(fresh.include_roster && !fresh.updated_roster);
    assert!(fresh.include_blackboard && !fresh.updated_blackboard);
    assert!(fresh.include_active_goal && !fresh.updated_active_goal);
    assert!(fresh.include_docs_toc && !fresh.updated_docs_toc);
    assert!(fresh.include_room_docs && !fresh.updated_room_docs);
    assert!(fresh.include_memories && !fresh.updated_memories);
    assert!(fresh.include_topics && !fresh.updated_topics);
    assert!(!fresh.include_skills);
    assert!(!fresh.include_milestones);

    // Resumed turn with identical content skips every static section including roster & topics
    let same = compute_context_delta(&v1, &v1, true);
    assert!(!same.include_roster);
    assert!(!same.include_blackboard);
    assert!(!same.include_active_goal);
    assert!(!same.include_docs_toc);
    assert!(!same.include_room_docs);
    assert!(!same.include_memories);
    assert!(!same.include_skills);
    assert!(!same.include_milestones);
    assert!(!same.include_topics);

    // Resumed turn where roster + docs_toc + milestones + topics changed includes ONLY those with updated=true
    let v2 = ContextFingerprints {
        roster: fingerprint_text("群A|老大|开发|冷静|@方案、@审核、@开发"),
        active_goal: fingerprint_text("登录页权限控制"),
        docs_toc: fingerprint_text("Doc #1 v2\nDoc #2 v1"),
        room_docs: fingerprint_text("RoomDoc #1 v2"),
        milestones: fingerprint_text("M1:鉴权交付:50"),
        topics: fingerprint_text("#1|read|4|接口规范\n#2|unread|3|缓存设计"),
        ..v1.clone()
    };
    let changed = compute_context_delta(&v1, &v2, true);
    assert!(changed.include_roster && changed.updated_roster);
    assert!(!changed.include_blackboard);
    assert!(changed.include_active_goal && changed.updated_active_goal);
    assert!(changed.include_docs_toc && changed.updated_docs_toc);
    assert!(changed.include_room_docs && changed.updated_room_docs);
    assert!(changed.include_milestones && changed.updated_milestones);
    assert!(changed.include_topics && changed.updated_topics);
    assert!(!changed.include_memories);
}
