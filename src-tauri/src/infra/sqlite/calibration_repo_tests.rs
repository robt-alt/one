use super::*;

fn mk_ev(id: &str, kind: &str, summary: &str, ts: f64) -> AgentCalibrationEvent {
    AgentCalibrationEvent {
        id: id.into(),
        agent_id: "ag_4".into(),
        role_key: "execution".into(),
        room_id: "rm_1".into(),
        root_workspace_id: "ws_1".into(),
        event_kind: kind.into(),
        trigger_source: if kind == "solo_miss" { "chat_block" } else { "chat_approved" }.into(),
        rework_rounds: 0,
        source_msg_id: None,
        work_order_id: String::new(),
        defect_summary: summary.into(),
        promoted_memory_id: String::new(),
        created_at: ts,
    }
}

#[test]
fn calibration_misses_decay_after_two_consecutive_clean_solo_approvals() {
    let single_ok_still_active = vec![
        mk_ev("e3", "solo_ok", "", 30.0),
        mk_ev("e2", "solo_miss", "漏了跨平台并发隔离", 20.0),
    ];
    let active = select_active_calibration_misses(&single_ok_still_active);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, "e2");

    let two_oks_clear = vec![
        mk_ev("e4", "solo_ok", "", 40.0),
        mk_ev("e3", "solo_ok", "", 30.0),
        mk_ev("e2", "solo_miss", "漏了跨平台并发隔离", 20.0),
    ];
    assert!(select_active_calibration_misses(&two_oks_clear).is_empty());

    let newer_miss_after_decay = vec![
        mk_ev("e5", "solo_miss", "接口契约遗漏 timeout", 50.0),
        mk_ev("e4", "solo_ok", "", 40.0),
        mk_ev("e3", "solo_ok", "", 30.0),
        mk_ev("e2", "solo_miss", "旧问题已衰减", 20.0),
    ];
    let active2 = select_active_calibration_misses(&newer_miss_after_decay);
    assert_eq!(active2.len(), 1);
    assert_eq!(active2[0].id, "e5");
}
