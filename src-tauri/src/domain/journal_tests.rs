use super::*;
use serde_json::{json, Map};

fn make_agent_msg(id: i64, agent_id: &str, content: &str) -> Message {
    Message {
        id,
        room_id: "r1".to_string(),
        sender_type: "agent".to_string(),
        sender_id: agent_id.to_string(),
        sender_name: "开发工程师".to_string(),
        content: content.to_string(),
        attachments: vec![],
        mentions: vec![],
        meta: Map::new(),
        created_at: 1_766_500_000.0,
    }
}

fn sample_prev_stage(day: &str, milestone_seq: i32) -> AgentJournal {
    AgentJournal {
        id: "jrn_prev".to_string(),
        room_id: "r1".to_string(),
        agent_id: "dev".to_string(),
        agent_name: "开发工程师".to_string(),
        role_key: "execution".to_string(),
        kind: "stage".to_string(),
        period_key: day.to_string(),
        start_msg_id: 10,
        end_msg_id: 20,
        milestone_id: String::new(),
        milestone_ids: vec![],
        room_doc_ids: vec![],
        milestone_seq,
        summary: "完成了登录鉴权服务改造，落地 JWT 签发与 Refresh Token 单次轮换防重放机制，补充并发刷新锁与单元测试。".to_string(),
        responsibilities: "负责鉴权网关与会话刷新模块编码实现".to_string(),
        deliverables: vec!["auth_gateway.rs".to_string()],
        open_items: "待确认 Refresh Token 过期时间默认值".to_string(),
        source_stage_ids: vec![],
        author_mode: "self_fork".to_string(),
        author_agent_name: "开发工程师".to_string(),
        access_count: 0,
        created_at: 1_766_500_000.0,
        updated_at: 1_766_500_000.0,
    }
}

#[test]
fn min_activity_guard_skips_trivial_ack_but_allows_substantive_or_artifact_turns() {
    let trivial = vec![make_agent_msg(21, "dev", "收到，好的没问题")];
    assert!(!passes_min_activity_guard("dev", &trivial));
    assert!(!passes_min_activity_guard("other_agent", &trivial));

    let mut with_verdict = make_agent_msg(22, "dev", "通过");
    with_verdict.meta.insert("handoff_status".to_string(), json!("APPROVED"));
    assert!(passes_min_activity_guard("dev", &[with_verdict]));

    let long_msg = make_agent_msg(23, "dev", &"详细完成了并发锁保护与边界重试单元测试并通过全部验证。".repeat(4));
    assert!(passes_min_activity_guard("dev", &[long_msg]));
}

#[test]
fn similarity_precheck_extends_same_topic_followup_but_forces_new_on_new_topic_or_deliverable() {
    let prev = sample_prev_stage("2026-12-23", 1);

    // 1. Short same-topic follow-up on same day & milestone -> EXTEND range (0 CLI calls!)
    let followup = vec![make_agent_msg(
        25,
        "dev",
        "已按约定把 Refresh Token 单次轮换防重放的默认过期时间调成 14 天，单元测试继续通过。",
    )];
    assert!(should_extend_previous_stage_report("dev", &followup, &prev, 1, "2026-12-23"));

    // 2. Completely different topic -> MUST generate new Stage Report
    let new_topic = vec![make_agent_msg(
        26,
        "dev",
        "开始排查 PostgreSQL 慢查询与复合索引执行计划，准备重写账单聚合分页接口。",
    )];
    assert!(!should_extend_previous_stage_report("dev", &new_topic, &prev, 1, "2026-12-23"));

    // 3. Crossed milestone or next calendar day -> MUST generate new Stage Report
    assert!(!should_extend_previous_stage_report("dev", &followup, &prev, 2, "2026-12-23"));
    assert!(!should_extend_previous_stage_report("dev", &followup, &prev, 1, "2026-12-24"));

    // 4. Carries a new Workbench delivery -> MUST generate new Stage Report
    let mut deliv_msg = followup[0].clone();
    deliv_msg.meta.insert("work_order_id".to_string(), json!("wo_123"));
    assert!(!should_extend_previous_stage_report("dev", &[deliv_msg], &prev, 1, "2026-12-23"));
}

#[test]
fn parse_stage_report_json_and_weekly_rollup_preserve_ranges_and_sources() {
    let raw = r#"```json
        {
          "summary": "完成支付回调验签与幂等表落地",
          "responsibilities": "负责后端支付网关开发",
          "deliverables": ["payment_webhook.rs", "Doc #5"],
          "open_items": "等待沙箱联调",
          "critique_lessons": [{"title": "验签须用常量时间比较", "content": "避免时序攻击"}]
        }
        ```"#;
    let parsed = parse_stage_report_output(raw, "开发").expect("valid json");
    assert_eq!(parsed.summary, "完成支付回调验签与幂等表落地");
    assert_eq!(parsed.deliverables.len(), 2);
    assert_eq!(parsed.critique_lessons.len(), 1);

    let s1 = sample_prev_stage("2026-12-22", 1);
    let mut s2 = sample_prev_stage("2026-12-23", 1);
    s2.id = "jrn_2".to_string();
    s2.start_msg_id = 21;
    s2.end_msg_id = 45;
    s2.deliverables = vec!["payment_webhook.rs".to_string()];

    let (lo, hi, sources, weekly) =
        build_weekly_rollup_draft(&[s1, s2], "2026-W52", PromptLocale::ZhCn).unwrap();
    assert_eq!(lo, 10);
    assert_eq!(hi, 45);
    assert_eq!(sources, vec!["jrn_prev".to_string(), "jrn_2".to_string()]);
    assert!(weekly.summary.contains("2026-W52"));
    assert!(weekly.deliverables.contains(&"auth_gateway.rs".to_string()));
    assert!(weekly.deliverables.contains(&"payment_webhook.rs".to_string()));
}

#[test]
fn tiered_recall_prefers_current_week_stages_and_past_week_rollups_without_duplication() {
    // Current week is 2026-W52 (2026-12-21..2026-12-27); past weeks are W51 and W50.
    let cur_stage = sample_prev_stage("2026-12-24", 2);
    let mut cur_weekly = sample_prev_stage("2026-W52", 2);
    cur_weekly.id = "jrn_w52".to_string();
    cur_weekly.kind = "weekly".to_string();
    cur_weekly.source_stage_ids = vec![cur_stage.id.clone()];

    let mut past_w51_weekly = sample_prev_stage("2026-W51", 1);
    past_w51_weekly.id = "jrn_w51".to_string();
    past_w51_weekly.kind = "weekly".to_string();
    past_w51_weekly.source_stage_ids = vec!["jrn_w51_s1".to_string(), "jrn_w51_s2".to_string()];

    let mut past_w51_stage1 = sample_prev_stage("2026-12-16", 1);
    past_w51_stage1.id = "jrn_w51_s1".to_string();
    let mut past_w51_stage2 = sample_prev_stage("2026-12-18", 1);
    past_w51_stage2.id = "jrn_w51_s2".to_string();

    // Past week W50 had only 1 stage report (no weekly rollup) -> must still be recalled!
    let mut past_w50_solo = sample_prev_stage("2026-12-10", 1);
    past_w50_solo.id = "jrn_w50_solo".to_string();

    let all = vec![
        cur_weekly,
        cur_stage.clone(),
        past_w51_weekly,
        past_w51_stage2,
        past_w51_stage1,
        past_w50_solo,
    ];
    let picked = select_tiered_journals_for_recall(&all, "2026-W52", 10);
    let ids: Vec<&str> = picked.iter().map(|j| j.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["jrn_prev", "jrn_w51", "jrn_w50_solo"],
        "Must drop overlapping current-week weekly and rolled-up past stages while keeping solo past stages"
    );
}

#[test]
fn match_room_doc_ids_for_stage_captures_handoff_explicit_refs_and_author_window() {
    let doc1 = RoomDoc {
        id: 1,
        room_id: "r1".to_string(),
        title: "其他无关文档".to_string(),
        category: "note".to_string(),
        summary: String::new(),
        content: String::new(),
        author_agent_id: "ag_other".to_string(),
        author_name: "其他".to_string(),
        source_msg_id: None,
        parent_doc_id: None,
        relation: String::new(),
        version: 1,
        promoted_project_doc_id: None,
        promoted_version: 0,
        created_at: 100.0,
        updated_at: 100.0,
    };
    let doc3 = RoomDoc {
        id: 3,
        title: "PDF 转 Word 小工具（CLI 一期）实施方案".to_string(),
        author_agent_id: "ag_arch".to_string(),
        created_at: 1000.0,
        updated_at: 1005.0,
        ..doc1.clone()
    };
    let doc4 = RoomDoc {
        id: 4,
        title: "评审报告".to_string(),
        author_agent_id: "ag_rev".to_string(),
        created_at: 1010.0,
        updated_at: 1012.0,
        ..doc1.clone()
    };
    let mut handoff_msg = make_agent_msg(208, "ag_rev", "通过，交接给开发");
    handoff_msg.created_at = 1015.0;
    handoff_msg.meta.insert(
        "handoff_card".to_string(),
        json!({
            "to_agent_ids": ["ag_dev"],
            "room_docs": [{ "id": 4, "title": "评审报告", "version": 2 }]
        }),
    );
    let mut dev_msg = make_agent_msg(
        210,
        "ag_dev",
        "接手方案 #3 v2 后开工，任务板 #1 已建好，引用 #199。",
    );
    dev_msg.created_at = 1020.0;

    let matched = match_room_doc_ids_for_stage(
        "ag_dev",
        &[handoff_msg, dev_msg],
        &[210],
        &[doc1.clone(), doc3.clone(), doc4.clone()],
        &["对《PDF 转 Word 小工具（CLI 一期）实施方案》复核完成"],
    );
    assert!(matched.contains(&3), "should match 方案 #3 v2 / title");
    assert!(matched.contains(&4), "should match incoming handoff_card doc #4");
    assert!(!matched.contains(&1), "must NOT falsely match 任务板 #1");

    // Reviewer's authored doc #4 within timestamp window must match even with empty message meta.
    let mut rev_msg = make_agent_msg(208, "ag_rev", "已完成评审");
    rev_msg.created_at = 1013.0;
    let rev_matched = match_room_doc_ids_for_stage(
        "ag_rev",
        &[rev_msg],
        &[208],
        &[doc1, doc3, doc4],
        &[],
    );
    assert_eq!(rev_matched, vec![4]);
}
