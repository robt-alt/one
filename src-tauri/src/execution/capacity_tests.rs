use std::collections::BTreeMap;

use super::{
    evaluate_candidate_admission, evaluate_yield_action, select_next_admissible, ActiveSlotView,
    AdmissionVerdict, CapacityCandidate, CapacityLimitsSpec, CapacityWaitReason, UnblockFact,
    YieldAction,
};

fn slot(
    turn_id: &str,
    space_id: &str,
    agent_id: &str,
    task_key: Option<&str>,
    is_direct_reply: bool,
    safe_to_yield: bool,
    borrowed_reserved_slot: bool,
) -> ActiveSlotView {
    ActiveSlotView {
        turn_id: turn_id.to_string(),
        space_id: space_id.to_string(),
        session_id: format!("sess_{turn_id}"),
        native_key: None,
        agent_id: agent_id.to_string(),
        task_key: task_key.map(str::to_string),
        is_direct_reply,
        safe_to_yield,
        borrowed_reserved_slot,
        is_yielding: false,
        is_checking: false,
    }
}

fn cand(
    turn_id: &str,
    space_id: &str,
    agent_id: &str,
    task_key: Option<&str>,
    is_direct_reply: bool,
    safe_to_yield: bool,
    first_ready_at: f64,
) -> CapacityCandidate {
    CapacityCandidate {
        turn_id: turn_id.to_string(),
        space_id: space_id.to_string(),
        session_id: format!("sess_{turn_id}"),
        native_key: None,
        agent_id: agent_id.to_string(),
        task_key: task_key.map(str::to_string),
        is_direct_reply,
        safe_to_yield,
        first_ready_at,
        unblocks: Vec::new(),
    }
}

#[test]
fn a237_direct_reply_reservation_borrow_yield_and_promotion_when_normal_slot_opens() {
    let limits = CapacityLimitsSpec {
        global_max: 2,
        default_per_agent_max: 3,
        direct_reply_reservation: 1,
        agent_overrides: BTreeMap::new(),
    };

    // 1 normal background slot active -> non-yieldable background task CANNOT borrow the reserved slot!
    let active1 = vec![slot("t_bg1", "sp1", "ag1", Some("work/1"), false, false, false)];
    let unsafe_bg = cand("t_bg2", "sp1", "ag2", Some("work/2"), false, false, 10.0);
    assert_eq!(
        evaluate_candidate_admission(&limits, &active1, &[], &unsafe_bg),
        AdmissionVerdict::Wait(CapacityWaitReason::GlobalLimit)
    );

    // Safe-to-yield background task CAN borrow the reserved slot when 0 DirectReply waiters exist!
    let safe_bg = cand("t_bg_safe", "sp1", "ag2", Some("work/2"), false, true, 11.0);
    assert_eq!(
        evaluate_candidate_admission(&limits, &active1, &[], &safe_bg),
        AdmissionVerdict::Admit {
            borrowed_reserved_slot: true
        }
    );

    // If a DirectReply is waiting, borrowing MUST stop immediately even for safe_to_yield!
    let chat_waiter = cand("t_chat", "sp1", "ag1", None, true, false, 12.0);
    assert_eq!(
        evaluate_candidate_admission(&limits, &active1, &[chat_waiter.clone()], &safe_bg),
        AdmissionVerdict::Wait(CapacityWaitReason::GlobalLimit)
    );
    // And select_next_admissible MUST pick DirectReply ahead of safe_bg!
    let waiting = vec![safe_bg.clone(), chat_waiter.clone()];
    assert_eq!(
        select_next_admissible(&limits, &active1, &waiting),
        Some((1, false))
    );

    // Once safe_bg borrowed slot 2 and a DirectReply arrives -> RequestYield triggers on borrower!
    let active_full = vec![
        slot("t_bg1", "sp1", "ag1", Some("work/1"), false, false, false),
        slot("t_bg_safe", "sp1", "ag2", Some("work/2"), false, true, true),
    ];
    assert_eq!(
        evaluate_yield_action(&limits, &active_full, &[chat_waiter.clone()]),
        YieldAction::RequestYield {
            borrower_turn_id: "t_bg_safe".to_string(),
            waiting_direct_reply_turn_id: "t_chat".to_string(),
        }
    );

    // If normal slot t_bg1 finishes FIRST while t_bg_safe was yielding -> promote t_bg_safe to normal!
    let mut yielding_borrower = slot("t_bg_safe", "sp1", "ag2", Some("work/2"), false, true, true);
    yielding_borrower.is_yielding = true;
    assert_eq!(
        evaluate_yield_action(&limits, &[yielding_borrower], &[chat_waiter]),
        YieldAction::PromoteBorrowerToNormal {
            borrower_turn_id: "t_bg_safe".to_string(),
        }
    );
}

#[test]
fn a238_global_max_one_allows_background_when_no_direct_reply_waiting_but_prioritizes_chat() {
    let limits = CapacityLimitsSpec {
        global_max: 1,
        default_per_agent_max: 3,
        direct_reply_reservation: 1,
        agent_overrides: BTreeMap::new(),
    };
    let bg = cand("t_bg", "sp1", "ag1", Some("work/1"), false, false, 1.0);
    assert_eq!(
        evaluate_candidate_admission(&limits, &[], &[], &bg),
        AdmissionVerdict::Admit {
            borrowed_reserved_slot: false
        }
    );

    let chat = cand("t_chat", "sp1", "ag1", None, true, false, 5.0);
    let waiting = vec![bg.clone(), chat.clone()];
    // Even though bg was ready earlier (t=1.0 vs t=5.0), DirectReply wins!
    assert_eq!(select_next_admissible(&limits, &[], &waiting), Some((1, false)));
    assert_eq!(
        evaluate_candidate_admission(&limits, &[], &waiting, &bg),
        AdmissionVerdict::Wait(CapacityWaitReason::GlobalLimit)
    );
}

#[test]
fn a245_parent_already_counted_cannot_starve_earlier_ready_independent_child_unless_unblocking() {
    let mut overrides = BTreeMap::new();
    overrides.insert("ag1".to_string(), 1);
    let limits = CapacityLimitsSpec {
        global_max: 4,
        default_per_agent_max: 3,
        direct_reply_reservation: 1,
        agent_overrides: overrides,
    };

    // Parent P already holds 1 active slot on ag1 (member limit = 1).
    let active = vec![slot("p_turn1", "sp1", "ag1", Some("work/P"), false, false, false)];

    // Independent Child C became ready at t=10.0; Parent P submits another branch at t=20.0.
    let child_c = cand("c_turn1", "sp1", "ag1", Some("work/C"), false, false, 10.0);
    let parent_next = cand("p_turn2", "sp1", "ag1", Some("work/P"), false, false, 20.0);
    let waiting = vec![child_c.clone(), parent_next.clone()];

    // Anti-starvation guard: P MUST NOT piggyback via `already_counted` ahead of earlier-ready C!
    assert_eq!(
        evaluate_candidate_admission(&limits, &active, &waiting, &parent_next),
        AdmissionVerdict::Wait(CapacityWaitReason::MemberLimit)
    );

    // Now suppose C is actually blocked waiting for an output produced by `parent_next`:
    // `parent_next` carries an `UnblockFact` targeting `work/C` -> P IS permitted to run to unblock C!
    let mut parent_unblocker = parent_next.clone();
    parent_unblocker.unblocks.push(UnblockFact {
        blocked_target_id: "work/C".to_string(),
        missing_output: "spec_doc".to_string(),
        binding_revision: 1,
    });
    let waiting_unblock = vec![child_c.clone(), parent_unblocker.clone()];
    assert_eq!(
        evaluate_candidate_admission(&limits, &active, &waiting_unblock, &parent_unblocker),
        AdmissionVerdict::Admit {
            borrowed_reserved_slot: false
        }
    );

    // Once P finishes and releases its slot, C (ready at 10.0) beats later P (ready at 20.0)!
    assert_eq!(
        select_next_admissible(&limits, &[], &waiting),
        Some((0, false))
    );
}

#[test]
fn a240_member_limit_skips_blocked_member_and_admits_direct_reply_or_other_member() {
    let mut overrides = BTreeMap::new();
    overrides.insert("ag1".to_string(), 1);
    let limits = CapacityLimitsSpec {
        global_max: 4,
        default_per_agent_max: 3,
        direct_reply_reservation: 1,
        agent_overrides: overrides,
    };

    // ag1 already holds 1 distinct task (`sp1`, `work/1`).
    let active = vec![slot("t1", "sp1", "ag1", Some("work/1"), false, false, false)];

    // Another task for ag1 (ready earlier at t=1.0) is blocked by MemberLimit,
    // while ag2's task (t=2.0) AND ag1's DirectReply (t=3.0, task_key=None) are both eligible!
    let ag1_task2 = cand("t_ag1_2", "sp1", "ag1", Some("work/2"), false, false, 1.0);
    let ag2_task1 = cand("t_ag2_1", "sp1", "ag2", Some("work/3"), false, false, 2.0);
    let ag1_chat = cand("t_ag1_chat", "sp1", "ag1", None, true, false, 3.0);

    // With chat present, ag1's DirectReply skips ag1's MemberLimit and wins immediately!
    let waiting_with_chat = vec![ag1_task2.clone(), ag2_task1.clone(), ag1_chat];
    assert_eq!(
        select_next_admissible(&limits, &active, &waiting_with_chat),
        Some((2, false))
    );

    // Without chat, ag1_task2 is skipped and ag2_task1 is admitted!
    let waiting_bg = vec![ag1_task2, ag2_task1];
    assert_eq!(
        select_next_admissible(&limits, &active, &waiting_bg),
        Some((1, false))
    );
}

#[test]
fn a248_two_spaces_count_distinct_space_task_keys_separately_and_unblocks_prioritizes_ready_work() {
    let mut overrides = BTreeMap::new();
    overrides.insert("ag1".to_string(), 1);
    let limits = CapacityLimitsSpec {
        global_max: 4,
        default_per_agent_max: 3,
        direct_reply_reservation: 1,
        agent_overrides: overrides,
    };

    // Active task in space_a (`work/1`)
    let active = vec![slot("t_a", "space_a", "ag1", Some("work/1"), false, false, false)];
    // Same task_key string `work/1` in `space_b` is a DISTINCT `(space_id, task_key)` -> MemberLimit!
    let space_b_same_key = cand("t_b", "space_b", "ag1", Some("work/1"), false, false, 1.0);
    assert_eq!(
        evaluate_candidate_admission(&limits, &active, &[], &space_b_same_key),
        AdmissionVerdict::Wait(CapacityWaitReason::MemberLimit)
    );

    // Between two ordinary eligible background candidates, the one with `unblocks` goes first!
    let normal_bg = cand("t_norm", "space_a", "ag2", Some("work/10"), false, false, 1.0);
    let mut unblocker_bg = cand("t_unb", "space_a", "ag3", Some("work/11"), false, false, 50.0);
    unblocker_bg.unblocks.push(UnblockFact {
        blocked_target_id: "work/12".to_string(),
        missing_output: "schema".to_string(),
        binding_revision: 2,
    });
    assert_eq!(
        select_next_admissible(&limits, &[], &[normal_bg, unblocker_bg]),
        Some((1, false))
    );
}
