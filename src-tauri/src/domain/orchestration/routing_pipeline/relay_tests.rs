use super::*;
use serde_json::{json, Map};

fn mk_agent_msg(id: i64, has_write_perm: bool) -> Message {
    let mut meta = Map::new();
    if has_write_perm {
        meta.insert(
            "write_permission_request".to_string(),
            json!({ "title": "M1 国密拦截层", "target_cwd": "/tmp/repo" }),
        );
    }
    Message {
        id,
        room_id: "r1".to_string(),
        sender_type: "agent".to_string(),
        sender_id: "ag_5".to_string(),
        sender_name: "开发老王".to_string(),
        content: "已提交写入工单".to_string(),
        attachments: Vec::new(),
        mentions: Vec::new(),
        meta,
        created_at: 1.0,
    }
}

#[test]
fn unapproved_write_permission_in_same_trace_triggers_pending_human_gate() {
    let msgs = vec![mk_agent_msg(128, true), mk_agent_msg(129, false)];
    let none_launched = HashSet::new();
    assert!(trace_has_unapproved_write_permission(&msgs, &none_launched));

    let mut launched = HashSet::new();
    launched.insert(128);
    assert!(!trace_has_unapproved_write_permission(&msgs, &launched));
}

#[test]
fn structured_need_human_stops_cleanly_even_when_group_admin_is_enabled() {
    let room = Room {
        id: "rm_test".to_string(),
        name: "Test".to_string(),
        kind: "group".to_string(),
        cwd: String::new(),
        workspace_id: String::new(),
        auto_relay: true,
        max_hops: 0,
        pinned: false,
        blackboard: String::new(),
        active_goal: String::new(),
        active_goal_since_msg_id: 0,
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: true,
        admin_agent_id: "ag_1".to_string(),
        admin_provider: String::new(),
        admin_model: String::new(),
        admin_effort: String::new(),
        source_kind: String::new(),
        source_session_id: String::new(),
        last_read_msg_id: 0,
        unread_count: 0,
        dissolved_at: None,
        parent_room_id: String::new(),
        parent_msg_id: None,
        huddle_role_key: String::new(),
        huddle_lead_agent_id: String::new(),
        huddle_status: String::new(),
        huddle_context_scope: Default::default(),
        paused: false,
        message_count: 0,
        created_at: 0.0,
        updated_at: 0.0,
        members: Vec::new(),
        admin_agent: None,
        last_message: None,
    };
    let member_names = HashMap::new();
    let outcome = evaluate_relay_routing(&RelayContext {
        room: &room,
        hop: 1,
        wave_complete: true,
        wave_speakers: &["开发专家".to_string()],
        wave_hints: &[("开发专家".to_string(), "@ag_4 插件连上后续跑".to_string())],
        wave_reroutes: &[],
        wave_all_done: false,
        handoff_status: "NEED_HUMAN",
        mentioned_ids: &["ag_4".to_string()],
        next_hint: "@ag_4 插件连上后续跑",
        admin_managed: true,
        pending_required_left: false,
        pending_human_gate: false,
        member_names: &member_names,
        trace_nodes: &[],
    });
    assert_eq!(outcome.action, RelayAction::Stop);
    assert_eq!(outcome.trace.matched_rule, "WaitingForHumanRule");
}
