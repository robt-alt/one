use serde_json::{json, Map};

use super::*;

fn sample_milestone(seq: i32, title: &str, summary: &str, status: &str) -> RoomMilestone {
    RoomMilestone {
        id: format!("ms_{seq}"),
        room_id: "rm_parent".into(),
        seq,
        title: title.into(),
        start_msg_id: (seq as i64) * 10 - 9,
        end_msg_id: (seq as i64) * 10,
        summary: summary.into(),
        deliverables: vec![format!("产物{seq}")],
        status: status.into(),
        access_count: 0,
        created_at: 0.0,
        closed_at: 0.0,
    }
}

fn sample_msg(
    id: i64,
    sender_type: &str,
    sender_name: &str,
    content: &str,
    summary: Option<&str>,
    handoff_status: Option<&str>,
) -> Message {
    let mut meta = Map::new();
    if let Some(s) = summary {
        meta.insert("summary".into(), json!(s));
    }
    if let Some(hs) = handoff_status {
        meta.insert("handoff_status".into(), json!(hs));
    }
    Message {
        id,
        room_id: "rm_parent".into(),
        sender_type: sender_type.into(),
        sender_id: if sender_type == "user" { "user".into() } else { format!("ag_{id}") },
        sender_name: sender_name.into(),
        content: content.into(),
        attachments: vec![],
        mentions: vec![],
        meta,
        created_at: id as f64,
    }
}

fn sample_journal(id: &str, summary: &str, doc_ids: Vec<i64>) -> AgentJournal {
    AgentJournal {
        id: id.into(),
        room_id: "rm_parent".into(),
        agent_id: "ag_7".into(),
        agent_name: "设计小芳".into(),
        role_key: "creative".into(),
        kind: "stage".into(),
        period_key: "2026-12-27".into(),
        start_msg_id: 540,
        end_msg_id: 596,
        milestone_id: String::new(),
        milestone_ids: vec![],
        room_doc_ids: doc_ids,
        milestone_seq: 1,
        summary: summary.into(),
        responsibilities: "交互与视觉规范".into(),
        deliverables: vec!["风格A原型".into()],
        open_items: "待定页面主导航骨架".into(),
        source_stage_ids: vec![],
        author_mode: "self_fork".into(),
        author_agent_name: "设计小芳".into(),
        access_count: 0,
        created_at: 0.0,
        updated_at: 0.0,
    }
}

#[test]
fn capsule_returns_none_when_parent_has_no_alignment_state() {
    let out = build_huddle_parent_memory_capsule(&HuddleParentMemoryCapsuleInput {
        parent_active_goal: "   ",
        parent_blackboard: "",
        parent_milestones: &[],
        parent_active_messages: &[],
        self_parent_journals: &[],
        lead_shared_journal_ids: &[],
        allowed_room_doc_ids: &[],
        has_platform_mcp: true,
    });
    assert!(out.is_none());
}

#[test]
fn capsule_assembles_all_layers_filters_unauthorized_docs_and_dedups_shared_journals() {
    let milestones = vec![
        sample_milestone(1, "需求对齐", "明确纯工作协同定位，不取代飞书微信", "closed"),
        sample_milestone(2, "问题卡契约", "拍板来源防伪通道绑定与方案B分歧对照", "closed"),
    ];
    let mut rerouted = sample_msg(591, "agent", "审核专家", "已转交", Some("职责不符转交"), None);
    rerouted.meta.insert("rerouted".into(), json!(true));
    let msgs = vec![
        sample_msg(589, "agent", "设计师cc", "很长的正文...", Some("提交分歧对照A/B/C三方案"), Some("NEED_HUMAN")),
        sample_msg(590, "user", "用户", "按照b", None, None),
        rerouted,
        sample_msg(596, "agent", "设计师cc", "另一段正文", Some("v7.2 Act4两屏已画完并验收"), None),
        sample_msg(600, "user", "用户", "讨论页面布局", None, None),
    ];
    let self_journals = vec![
        sample_journal("jrn_shared", "已由主骨干共享的旧报告", vec![36]),
        sample_journal("jrn_mine", "完成95%单色呼吸感规范定稿", vec![36, 99]),
    ];

    let capsule = build_huddle_parent_memory_capsule(&HuddleParentMemoryCapsuleInput {
        parent_active_goal: "调研项目现有交互设计与流程",
        parent_blackboard: "心智锚点：消除4层信息损耗\n\n视觉：95%单色呼吸感",
        parent_milestones: &milestones,
        parent_active_messages: &msgs,
        self_parent_journals: &self_journals,
        lead_shared_journal_ids: &["jrn_shared".to_string()],
        allowed_room_doc_ids: &[36, 43],
        has_platform_mcp: true,
    })
    .expect("capsule should be built");

    assert!(capsule.contains("PARENT_MEMORY_CAPSULE"));
    assert!(capsule.contains("GOAL: 调研项目现有交互设计与流程"));
    assert!(capsule.contains("BLACKBOARD:\n心智锚点：消除4层信息损耗\n视觉：95%单色呼吸感"));
    assert!(capsule.contains("[M1 · 需求对齐]"));
    assert!(capsule.contains("[M2 · 问题卡契约]"));
    assert!(capsule.contains("[#589 @设计师cc [NEED_HUMAN]] 提交分歧对照A/B/C三方案"));
    assert!(capsule.contains("[#590 User] 按照b"));
    assert!(!capsule.contains("职责不符转交"), "rerouted notices must be filtered out");
    assert!(capsule.contains("[#596 @设计师cc] v7.2 Act4两屏已画完并验收"));
    assert!(capsule.contains("完成95%单色呼吸感规范定稿"));
    assert!(!capsule.contains("已由主骨干共享的旧报告"), "already Lead-shared journal must be deduplicated");
    assert!(capsule.contains("Authorized Docs: #36"));
    assert!(!capsule.contains("#99"), "unauthorized parent doc IDs must be stripped");
    assert!(capsule.contains("mode=\"outline\""));
    assert!(capsule.chars().count() <= HUDDLE_MEMORY_CAPSULE_MAX_CHARS);
}

#[test]
fn capsule_strictly_enforces_hard_char_budget_under_heavy_parent_history() {
    let huge_bb = "规则约束 ".repeat(400);
    let milestones: Vec<RoomMilestone> = (1..=8)
        .map(|i| sample_milestone(i, &format!("阶段里程碑{i}"), &"很长的阶段结论".repeat(40), "closed"))
        .collect();
    let msgs: Vec<Message> = (1..=30)
        .map(|i| {
            if i % 2 == 0 {
                sample_msg(i, "user", "用户", &"用户长指令".repeat(40), None, None)
            } else {
                sample_msg(i, "agent", "方案专家", "正文", Some(&"长总结".repeat(40)), None)
            }
        })
        .collect();
    let journals = vec![
        sample_journal("j1", &"第一份报告".repeat(80), vec![1, 2]),
        sample_journal("j2", &"第二份报告".repeat(80), vec![1, 2]),
    ];

    let capsule = build_huddle_parent_memory_capsule(&HuddleParentMemoryCapsuleInput {
        parent_active_goal: &"超长主目标".repeat(80),
        parent_blackboard: &huge_bb,
        parent_milestones: &milestones,
        parent_active_messages: &msgs,
        self_parent_journals: &journals,
        lead_shared_journal_ids: &[],
        allowed_room_doc_ids: &[1, 2],
        has_platform_mcp: true,
    })
    .expect("capsule should be built");

    assert!(
        capsule.chars().count() <= HUDDLE_MEMORY_CAPSULE_MAX_CHARS,
        "capsule len {} exceeded cap {}",
        capsule.chars().count(),
        HUDDLE_MEMORY_CAPSULE_MAX_CHARS
    );
    // Only the latest 3 milestones (M6..M8) should be eligible, never M1.
    assert!(!capsule.contains("[M1 ·"));
    assert!(capsule.contains("[M8 ·"));
}

#[test]
fn synth_parent_header_keeps_goal_and_blackboard_bounded() {
    assert!(build_huddle_synth_parent_header("", "   ").is_none());
    let hdr = build_huddle_synth_parent_header("主目标A", "黑板规则1\n\n黑板规则2").unwrap();
    assert!(hdr.contains("主群当前目标：主目标A"));
    assert!(hdr.contains("黑板规则1\n黑板规则2"));
    assert!(hdr.chars().count() <= MAX_SYNTH_HEADER_CHARS);
}
