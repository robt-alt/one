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
        chat_mode: "group".to_string(),
        cwd: String::new(),
        space_id: String::new(),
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

#[test]
fn explicit_handoff_fast_path_blocks_shadowed_non_leads_in_main_group_only() {
    let mk_member = |id: &str, name: &str, title: &str, is_role_lead: bool| -> crate::domain::room::RoomMember {
        crate::domain::room::RoomMember {
            agent: crate::domain::agent::Agent {
                id: id.into(),
                name: name.into(),
                title: title.into(),
                personality: String::new(),
                avatar_emoji: "🤖".into(),
                avatar_color: "#2563eb".into(),
                provider: "codex".into(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".into(),
                enabled_skills: vec![],
                node_id: String::new(),
                ephemeral_order_id: String::new(),
                max_parallel_tasks: None,
                created_at: 0.0,
                updated_at: 0.0,
            },
            room_nickname: String::new(),
            display_name: name.into(),
            is_role_lead,
            last_seen_msg_id: 0,
            session: crate::domain::room::RoomSession {
                provider_session_id: String::new(),
                fork_from_session_id: String::new(),
                turn_count: 0,
                status: "idle".into(),
                last_error: String::new(),
                session_usage: None,
            },
        }
    };

    let mut room: Room = serde_json::from_value(json!({
        "id": "rm_main",
        "name": "Main",
        "kind": "group",
        "cwd": "",
        "workspace_id": "ws_1",
        "auto_relay": true,
        "max_hops": 6,
        "pinned": false,
        "blackboard": "",
        "active_goal": "",
        "active_goal_since_msg_id": 0,
        "user_nickname": "",
        "avatar_emoji": "",
        "avatar_color": "",
        "avatar_url": "",
        "admin_enabled": false,
        "admin_agent_id": "ag_1",
        "admin_provider": "",
        "admin_model": "",
        "admin_effort": "",
        "source_kind": "",
        "source_session_id": "",
        "last_read_msg_id": 0,
        "unread_count": 0,
        "dissolved_at": null,
        "parent_room_id": "",
        "parent_msg_id": null,
        "huddle_role_key": "",
        "huddle_lead_agent_id": "",
        "huddle_status": "",
        "huddle_context_scope": {},
        "paused": false,
        "message_count": 0,
        "created_at": 0.0,
        "updated_at": 0.0,
        "members": [],
        "admin_agent": null,
        "last_message": null
    }))
    .unwrap();
    room.members = vec![
        mk_member("ag_2", "方案专家", "planning", true),
        mk_member("ag_6", "方案老李", "planning", false),
        mk_member("ag_4", "开发专家", "execution", true),
    ];

    let mut member_names = HashMap::new();
    member_names.insert("ag_2".into(), "方案专家".into());
    member_names.insert("ag_6".into(), "方案老李".into());
    member_names.insert("ag_4".into(), "开发专家".into());

    // Main group: shadowed non-lead ag_6 is stripped while Role Lead ag_4 passes through
    let mixed = evaluate_relay_routing(&RelayContext {
        room: &room,
        hop: 1,
        wave_complete: true,
        wave_speakers: &["方案专家".into()],
        wave_hints: &[],
        wave_reroutes: &[],
        wave_all_done: false,
        handoff_status: "",
        mentioned_ids: &["ag_6".into(), "ag_4".into()],
        next_hint: "",
        admin_managed: false,
        pending_required_left: false,
        pending_human_gate: false,
        member_names: &member_names,
        trace_nodes: &[],
    });
    assert_eq!(
        mixed.action,
        RelayAction::DispatchWave {
            target_ids: vec!["ag_4".into()],
            next_hop: 2,
            admin_managed: false,
        }
    );

    // Main group: mentioning ONLY shadowed non-lead ag_6 stops instead of waking ag_6
    let only_non_lead = evaluate_relay_routing(&RelayContext {
        room: &room,
        hop: 1,
        wave_complete: true,
        wave_speakers: &["方案专家".into()],
        wave_hints: &[],
        wave_reroutes: &[],
        wave_all_done: false,
        handoff_status: "",
        mentioned_ids: &["ag_6".into()],
        next_hint: "",
        admin_managed: false,
        pending_required_left: false,
        pending_human_gate: false,
        member_names: &member_names,
        trace_nodes: &[],
    });
    assert_eq!(only_non_lead.action, RelayAction::Stop);

    // Child Role Huddle: peer ag_6 is NOT shadowed and is dispatched normally
    let mut huddle = room.clone();
    huddle.parent_room_id = "rm_main".into();
    huddle.huddle_status = "active".into();
    let in_huddle = evaluate_relay_routing(&RelayContext {
        room: &huddle,
        hop: 1,
        wave_complete: true,
        wave_speakers: &["方案专家".into()],
        wave_hints: &[],
        wave_reroutes: &[],
        wave_all_done: false,
        handoff_status: "",
        mentioned_ids: &["ag_6".into()],
        next_hint: "",
        admin_managed: false,
        pending_required_left: false,
        pending_human_gate: false,
        member_names: &member_names,
        trace_nodes: &[],
    });
    assert_eq!(
        in_huddle.action,
        RelayAction::DispatchWave {
            target_ids: vec!["ag_6".into()],
            next_hop: 2,
            admin_managed: false,
        }
    );

    // User explicit `@non-lead` in main group still bypasses directly via ingress
    let ingress = crate::domain::orchestration::routing_pipeline::evaluate_ingress_routing(
        &crate::domain::orchestration::routing_pipeline::IngressContext {
            room: &room,
            content: "@方案老李 看下这个字段",
            explicit_mentions: &["ag_6".into()],
            trigger_all: false,
        },
    );
    assert_eq!(
        ingress.action,
        crate::domain::orchestration::routing_pipeline::IngressAction::Dispatch {
            target_ids: vec!["ag_6".into()],
            admin_managed: false,
        }
    );
}
