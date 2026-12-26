use super::*;
use serde_json::{json, Map};

fn make_msg(id: i64, sender_type: &str, sender_name: &str, content: &str, created_at: f64) -> Message {
    Message {
        id,
        room_id: "r1".to_string(),
        sender_type: sender_type.to_string(),
        sender_id: sender_name.to_string(),
        sender_name: sender_name.to_string(),
        content: content.to_string(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        meta: Map::new(),
        created_at,
    }
}

#[test]
fn separates_cross_topic_unread_minutes_from_verbatim_trigger() {
    let now = 1_766_500_000.0;
    let mut arch = make_msg(
        102,
        "agent",
        "架构师",
        &"方案详细分析：".repeat(60),
        now - 300.0,
    );
    arch.meta
        .insert("summary".to_string(), json!("敲定 JWT + Refresh Token 鉴权方案"));
    arch.meta
        .insert("cited_docs".to_string(), json!([{ "id": 4, "title": "鉴权设计" }]));

    let mut rev = make_msg(
        103,
        "agent",
        "审查官",
        &"审查发现 Refresh Token 需要单次轮换防重放。".repeat(20),
        now - 180.0,
    );
    rev.meta.insert("handoff_status".to_string(), json!("BLOCK"));
    rev.meta
        .insert("summary".to_string(), json!("Refresh Token 必须单次轮换防重放"));

    let short_confirm = make_msg(104, "user", "老大", "好，就按这个方案定了", now - 60.0);
    let trigger = make_msg(
        105,
        "user",
        "老大",
        "@开发工程师 按上面定的写登录接口，返回 { code: \"AUTH_EXPIRED\" }，别动 user.rs",
        now,
    );

    let plan = build_unread_context_plan(
        &[arch, rev, short_confirm, trigger],
        &[],
        Some(105),
        Some(105),
        true,
        true,
        &HashMap::new(),
        now,
        PromptLocale::ZhCn,
    );

    let minutes = plan.minutes_section.expect("minutes section present");
    let trig = plan.trigger_section.expect("trigger section present");

    // Long prior messages compressed to concise meeting minutes with artifact & verdict trail
    assert!(minutes.contains("#102"));
    assert!(minutes.contains("敲定 JWT + Refresh Token 鉴权方案"));
    assert!(minutes.contains("关联文档 #4"));
    assert!(minutes.contains("#103"));
    assert!(minutes.contains("审查打回 (BLOCK)"));
    // Short decision message kept verbatim
    assert!(minutes.contains("好，就按这个方案定了"));
    // Triggering message kept 100% verbatim
    assert!(trig.contains("#105"));
    assert!(trig.contains("AUTH_EXPIRED"));
    assert!(trig.contains("别动 user.rs"));
    assert!(!minutes.contains("#105"));
}

#[test]
fn en_us_minutes_have_zero_chinese_leakage_and_trigger_query_includes_parent_handoff() {
    let now = 1_766_500_000.0;
    let mut old_user = make_msg(201, "user", "", "Build auth gateway", now - 600.0);
    old_user.meta.insert("trace_id".to_string(), json!(201));

    let mut arch = make_msg(
        202,
        "agent",
        "",
        &format!("Detailed architecture notes with ```rust\nfn main() {{}}\n``` {}", "word ".repeat(60)),
        now - 300.0,
    );
    arch.meta.insert("handoff_status".to_string(), json!("APPROVED"));
    arch.meta
        .insert("cited_docs".to_string(), json!([{ "id": 7, "title": "Auth Spec" }]));

    let rev = make_msg(
        203,
        "agent",
        "Reviewer",
        "BLOCK: fix refresh_token replay window before merge",
        now,
    );

    let msgs = vec![old_user, arch, rev];
    let query = extract_trigger_query(&msgs, Some(201), Some(203));
    assert!(query.contains("Build auth gateway"));
    assert!(query.contains("refresh_token replay window"));

    let plan = build_unread_context_plan(
        &msgs,
        &[],
        Some(201),
        Some(203),
        true,
        true,
        &HashMap::new(),
        now,
        PromptLocale::EnUs,
    );
    let minutes = plan.minutes_section.expect("en-US minutes present");
    assert!(minutes.contains("@Member"));
    assert!(minutes.contains("[code]"));
    assert!(minutes.contains("Review APPROVED | Docs #7"));
    assert!(!minutes.contains("代码"));
    assert!(!minutes.contains('：'));
    assert!(!minutes.contains('｜'));
    assert!(!minutes.contains('（'));
}

#[test]
fn milestone_boundary_downweights_pre_milestone_unread_messages() {
    let now = 1_766_500_000.0;
    let ms = vec![
        RoomMilestone {
            id: "ms_1".to_string(),
            room_id: "r1".to_string(),
            seq: 1,
            title: "阶段1".to_string(),
            start_msg_id: 1,
            end_msg_id: 50,
            summary: "旧阶段1".to_string(),
            deliverables: vec![],
            status: "closed".to_string(),
            access_count: 0,
            created_at: now - 48.0 * 3600.0,
            closed_at: now - 48.0 * 3600.0,
        },
        RoomMilestone {
            id: "ms_2".to_string(),
            room_id: "r1".to_string(),
            seq: 2,
            title: "阶段2".to_string(),
            start_msg_id: 51,
            end_msg_id: 100,
            summary: "旧阶段2".to_string(),
            deliverables: vec![],
            status: "closed".to_string(),
            access_count: 0,
            created_at: now - 12.0 * 3600.0,
            closed_at: now - 12.0 * 3600.0,
        },
    ];

    // Msg #20 belongs to M1 (delta=2 -> gamma^2 = 0.0625 < COLD_ARCHIVE_THRESHOLD),
    // Msg #105 belongs to active M3 (delta=0 -> high retention),
    // Msg #106 is the trigger (Pinned).
    let old_m1 = make_msg(20, "agent", "设计师", "讨论首页按钮圆角细节", now - 3600.0);
    let active_m3 = make_msg(105, "agent", "架构师", "本阶段数据库分片设计已确认", now - 600.0);
    let trigger = make_msg(106, "user", "老大", "@开发 按最新分片设计落表", now);

    let plan = build_unread_context_plan(
        &[old_m1, active_m3, trigger],
        &ms,
        Some(106),
        Some(106),
        true,
        true,
        &HashMap::new(),
        now,
        PromptLocale::ZhCn,
    );
    let minutes = plan.minutes_section.expect("active phase minutes present");
    assert!(minutes.contains("#105"));
    assert!(!minutes.contains("#20"), "2-milestone-old unrelated chatter should be cold-archived");
}
