use super::*;
use serde_json::{json, Map};

fn sample_ms(seq: i32, title: &str, start: i64, end: i64, summary: &str, closed_at: f64) -> RoomMilestone {
    RoomMilestone {
        id: format!("ms_{seq}"),
        room_id: "r1".to_string(),
        seq,
        title: title.to_string(),
        start_msg_id: start,
        end_msg_id: end,
        summary: summary.to_string(),
        deliverables: vec![],
        status: "closed".to_string(),
        access_count: 0,
        created_at: closed_at,
        closed_at,
    }
}

#[test]
fn milestone_delta_and_active_boundary_compute_accurately() {
    let now = 1_766_500_000.0;
    let ms = vec![
        sample_ms(1, "鉴权基础", 1, 50, "完成 JWT 签发", now - 72.0 * 3600.0),
        sample_ms(2, "代理内核", 51, 120, "完成流式转发", now - 24.0 * 3600.0),
    ];

    assert_eq!(current_phase_seq(&ms), 3);
    assert_eq!(active_phase_start_msg_id(&ms), 120);
    // Active phase messages (#121+) have delta 0
    assert_eq!(resolve_message_milestone_delta(121, &ms), 0);
    // M2 messages (#51..=120) have delta 1 (3 - 2)
    assert_eq!(resolve_message_milestone_delta(88, &ms), 1);
    // M1 messages (#1..=50) have delta 2 (3 - 1)
    assert_eq!(resolve_message_milestone_delta(20, &ms), 2);
}

#[test]
fn old_milestone_drops_to_cold_unless_recalled_by_bm25_rrf() {
    let now = 1_766_500_000.0;
    let ms = vec![
        sample_ms(1, "M1 支付网关", 1, 40, "敲定 Stripe 回调签名校验与幂等重放防护", now - 200.0 * 3600.0),
        sample_ms(2, "M2 通知中心", 41, 90, "完成邮件模板与飞书推送适配", now - 24.0 * 3600.0),
    ];

    // Unrelated query: M1 (delta=2, gamma^2=0.0625) is filtered to Cold (0 bytes), M2 stays CompactLine
    let plan_unrelated = build_milestone_context_section(
        &ms,
        "给前端加个暗黑模式切换开关",
        &HashMap::new(),
        now,
        true,
        false,
        PromptLocale::ZhCn,
    );
    let text_unrelated = plan_unrelated.section.unwrap_or_default();
    assert!(!text_unrelated.contains("M1"), "old unrelated M1 should drop to cold: {text_unrelated}");
    assert!(text_unrelated.contains("M2"), "recent M2 should stay as compact summary");

    // Query hitting message #18 inside M1 via FTS5 BM25 rank #1 pulls M1 back with #1~#40 anchor!
    let mut bm25 = HashMap::new();
    bm25.insert(18, 1);
    let plan_recalled = build_milestone_context_section(
        &ms,
        "复用之前 Stripe 回调签名校验逻辑",
        &bm25,
        now,
        true,
        false,
        PromptLocale::ZhCn,
    );
    let text_recalled = plan_recalled.section.expect("recalled section present");
    assert!(text_recalled.contains("M1"));
    assert!(text_recalled.contains("#1~#40"));
    assert!(plan_recalled.recalled_milestone_ids.contains(&"ms_1".to_string()));
}

#[test]
fn rule_based_milestone_summary_extracts_summaries_and_deliverables() {
    let mut m1 = Message {
        id: 10,
        room_id: "r1".to_string(),
        sender_type: "agent".to_string(),
        sender_id: "arch".to_string(),
        sender_name: "架构师".to_string(),
        content: "详细分析".to_string(),
        attachments: vec![],
        mentions: vec![],
        meta: Map::new(),
        created_at: 100.0,
    };
    m1.meta.insert("summary".to_string(), json!("确定采用 SQLite FTS5 trigram 索引"));
    m1.meta.insert("cited_docs".to_string(), json!([{ "id": 3, "title": "检索架构" }]));

    let mut m2 = Message {
        id: 11,
        room_id: "r1".to_string(),
        sender_type: "system".to_string(),
        sender_id: "work".to_string(),
        sender_name: "WorkOrder".to_string(),
        content: "[delivered] 实现 FTS5".to_string(),
        attachments: vec![],
        mentions: vec![],
        meta: Map::new(),
        created_at: 110.0,
    };
    m2.meta.insert("work_milestone".to_string(), json!("delivered"));
    m2.meta.insert("sys_params".to_string(), json!({ "title": "实现 FTS5 索引" }));

    let (summary, deliverables) =
        build_rule_based_milestone_summary(&[m1, m2], "第一阶段检索底座", PromptLocale::ZhCn);
    assert!(summary.contains("确定采用 SQLite FTS5 trigram 索引"));
    assert!(deliverables.iter().any(|d| d.contains("Doc #3")));
    assert!(deliverables.iter().any(|d| d.contains("实现 FTS5 索引")));
}

#[test]
fn resolve_tasks_for_stage_report_handles_multi_task_span_and_skips_silent_middle() {
    let mut t1 = sample_ms(1, "设计接口安全加解密方案", 107, 110, "完成加密前提梳理", 100.0);
    t1.status = "closed".to_string();
    let mut t2 = sample_ms(2, "临时小任务", 111, 114, "短暂插曲", 200.0);
    t2.status = "closed".to_string();
    let mut t3 = sample_ms(3, "建立接口接收数据模型", 115, 0, "", 0.0);
    t3.status = "active".to_string();
    let tasks = vec![t1, t2, t3];

    // Quick pivot A -> B before 30m idle report: authored in T1 (#109) and T3 (#116), silent in T2.
    let matched = resolve_tasks_for_stage_report(107, 118, &[109, 116], &tasks);
    let ids: Vec<&str> = matched.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["ms_1", "ms_3"]);

    // Span across adjacent closed T1 + closed T2 + active T3
    let all_three = resolve_tasks_for_stage_report(107, 118, &[109, 112, 116], &tasks);
    let ids3: Vec<&str> = all_three.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids3, vec!["ms_1", "ms_2", "ms_3"]);

    // Purely inside T1 must not leak into T2 or active T3
    let only_t1 = resolve_tasks_for_stage_report(107, 110, &[109], &tasks);
    assert_eq!(only_t1.len(), 1);
    assert_eq!(only_t1[0].id, "ms_1");
}
