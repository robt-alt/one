use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::params;

use crate::execution::ports::{Clock, SessionCapacityPort};
use crate::execution::wire::{GrantSnapshot, Mode, ProviderEnvironment, V1};
use crate::infra::sqlite::db::Database;
use crate::sessions::context::{
    evaluate_context_decision, provider_supports_native_resume, ContextBudgetInput,
    ContextDecision, ContextRolloverReason, SummaryBundleInput,
};
use crate::sessions::coordinator::{CapacityLimits, LeaseState};
use crate::sessions::lease::{
    Admission, HandoffResult, OpenedSession, SessionMode, TurnClass, TurnEnd, TurnIntent,
    WaitReason,
};
use crate::sessions::manager::SessionManager;
use crate::sessions::store::{
    create_imported_session_and_ref_in_tx, POST_DELIVERY_SESSION_TTL_SECS,
};

struct MutableClock(Mutex<f64>);
impl MutableClock {
    fn new(now: f64) -> Self {
        Self(Mutex::new(now))
    }
    fn set(&self, now: f64) {
        *self.0.lock().unwrap() = now;
    }
}
impl Clock for MutableClock {
    fn unix_seconds(&self) -> f64 {
        *self.0.lock().unwrap()
    }
    fn elapsed(&self) -> Duration {
        Duration::from_secs(0)
    }
}

struct ConstClock(f64);
impl Clock for ConstClock {
    fn unix_seconds(&self) -> f64 {
        self.0
    }
    fn elapsed(&self) -> Duration {
        Duration::from_secs(0)
    }
}

fn sample_env(provider: &str) -> ProviderEnvironment {
    ProviderEnvironment {
        v: V1,
        provider_id: provider.to_string(),
        account_ref: "acct_1".to_string(),
        harness: provider.to_string(),
        model: "claude-sonnet".to_string(),
        reasoning_effort: None,
        cwd_identity: "/tmp/ws1".to_string(),
        sandbox_mode: "safe".to_string(),
        isolation_ref: "iso_1".to_string(),
        startup_fingerprint: "fp_1".to_string(),
    }
}

fn sample_grant() -> GrantSnapshot {
    GrantSnapshot {
        v: V1,
        actor_id: "user_1".to_string(),
        grant_revision: 1,
        grant_refs: Vec::new(),
        capability_ids: Vec::new(),
        resource_ids: Vec::new(),
        materials: BTreeMap::new(),
        visible_history_refs: Vec::new(),
    }
}

fn make_intent(
    turn_id: &str,
    space_id: &str,
    agent_id: &str,
    task_key: Option<&str>,
    class: TurnClass,
    preferred_mode: Option<SessionMode>,
) -> TurnIntent {
    TurnIntent {
        turn_id: turn_id.to_string(),
        request_id: format!("req_{turn_id}"),
        space_id: space_id.to_string(),
        owner_kind: "work".to_string(),
        owner_id: "wo_1".to_string(),
        agent_id: agent_id.to_string(),
        task_key: task_key.map(str::to_string),
        attempt: None,
        responsibility: "dev".to_string(),
        subject_key: "sub_1".to_string(),
        grant: sample_grant(),
        environment: sample_env("claude"),
        class,
        safe_to_yield: false,
        preferred_mode,
        first_ready_at: None,
        unblocks: Vec::new(),
    }
}

#[test]
fn p0_8_strict_fork_returning_source_id_and_resume_mismatch_are_rejected_before_send() {
    let db = Database::open_in_memory().unwrap();
    let mgr = SessionManager::new(db, Arc::new(ConstClock(1000.0)), "boot_1", CapacityLimits::default());

    // 1. Fresh turn establishes native_id = "S1" and finishes cleanly
    let Admission::Granted(mut l1) = mgr
        .acquire(&make_intent("t1", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, Some(SessionMode::Fresh)))
        .unwrap()
    else {
        panic!("expected granted");
    };
    let mut permit1 = mgr
        .record_session(
            &mut l1,
            &OpenedSession {
                observed_mode: Mode::Fresh,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S1".to_string()),
                source_native_id: None,
                handshake_ref: "hs_1".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap();
    assert!(permit1.consume());
    assert!(!permit1.consume(), "SendPermit must be strictly one-shot");
    mgr.finish(
        l1,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: Some("nt_1".to_string()),
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: Some(86400.0),
        },
    )
    .unwrap();

    // 2. Fork from S1 that buggy-returns source ID "S1" MUST be rejected with 0 send permits!
    let Admission::Granted(mut l_fork) = mgr
        .acquire(&make_intent(
            "t_fork",
            "sp1",
            "ag1",
            Some("work/2"),
            TurnClass::BackgroundWork,
            Some(SessionMode::Fork("S1".to_string())),
        ))
        .unwrap()
    else {
        panic!("expected granted fork lease");
    };
    let fork_err = mgr
        .record_session(
            &mut l_fork,
            &OpenedSession {
                observed_mode: Mode::Fork,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S1".to_string()),
                source_native_id: Some("S1".to_string()),
                handshake_ref: "hs_fork_bad".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap_err();
    assert_eq!(fork_err.code, "session.fork_returned_source_id");
    mgr.finish(
        l_fork,
        TurnEnd {
            confirmed_stopped: true,
            status: "void".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: None,
        },
    )
    .unwrap();

    // 3. Resume S1 that silently swaps to "S_OTHER" MUST be rejected!
    let Admission::Granted(mut l_res) = mgr
        .acquire(&make_intent(
            "t_res",
            "sp1",
            "ag1",
            Some("work/1"),
            TurnClass::BackgroundWork,
            Some(SessionMode::Resume("S1".to_string())),
        ))
        .unwrap()
    else {
        panic!("expected granted resume lease");
    };
    let res_err = mgr
        .record_session(
            &mut l_res,
            &OpenedSession {
                observed_mode: Mode::Resume,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S_OTHER".to_string()),
                source_native_id: None,
                handshake_ref: "hs_res_bad".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap_err();
    assert_eq!(res_err.code, "session.resume_native_id_changed");
    mgr.finish(
        l_res,
        TurnEnd {
            confirmed_stopped: true,
            status: "void".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: None,
        },
    )
    .unwrap();
}

#[test]
fn p0_9_abnormal_drop_moves_lease_to_checking_and_preserves_capacity_until_reconciled() {
    let db = Database::open_in_memory().unwrap();
    let limits = CapacityLimits {
        global_max: 2,
        default_per_agent_max: 1,
        direct_reply_reservation: 1,
        agent_overrides: BTreeMap::new(),
    };
    let mgr = SessionManager::new(db, Arc::new(ConstClock(2000.0)), "boot_1", limits);

    let (turn_id, fence) = {
        let Admission::Granted(lease) = mgr
            .acquire(&make_intent(
                "t_drop",
                "sp1",
                "ag1",
                Some("work/1"),
                TurnClass::BackgroundWork,
                Some(SessionMode::Fresh),
            ))
            .unwrap()
        else {
            panic!("expected granted");
        };
        (lease.turn_id.clone(), lease.fence)
        // Dropped without calling `mgr.finish(...)`!
    };

    // Wait briefly for supervisor thread to mark Checking
    for _ in 0..50 {
        if mgr.coordinator().lease_state(&turn_id) == Some(LeaseState::Checking) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(mgr.coordinator().lease_state(&turn_id), Some(LeaseState::Checking));

    // Capacity is STILL held while Checking: a second distinct background task for ag1 queues with MemberLimit!
    let second = mgr
        .acquire(&make_intent(
            "t_bg2",
            "sp1",
            "ag1",
            Some("work/2"),
            TurnClass::BackgroundWork,
            Some(SessionMode::Fresh),
        ))
        .unwrap();
    assert!(matches!(second, Admission::Queued(WaitReason::MemberLimit)));

    // DirectReply for ag1 skips member task count AND uses the reserved chat slot!
    let chat = mgr
        .acquire(&make_intent(
            "t_chat",
            "sp1",
            "ag1",
            None,
            TurnClass::DirectReply,
            Some(SessionMode::Fresh),
        ))
        .unwrap();
    assert!(matches!(chat, Admission::Granted(_)));

    // Stale fence cannot release t_drop; exact fence releases it cleanly
    assert!(!mgr.resolve_checking_lease(&turn_id, fence + 99));
    assert!(mgr.resolve_checking_lease(&turn_id, fence));
    assert_eq!(mgr.coordinator().lease_state(&turn_id), None);
}

#[test]
fn d84_two_spaces_do_not_cross_reuse_sessions_and_capacity_port_works() {
    let db = Database::open_in_memory().unwrap();
    let mgr = SessionManager::new(db, Arc::new(ConstClock(3000.0)), "boot_1", CapacityLimits::default());

    let Admission::Granted(mut l_sp1) = mgr
        .acquire(&make_intent("t_sp1", "space_a", "ag1", Some("work/1"), TurnClass::BackgroundWork, None))
        .unwrap()
    else {
        panic!("expected granted");
    };
    let _ = mgr
        .record_session(
            &mut l_sp1,
            &OpenedSession {
                observed_mode: Mode::Fresh,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S_SPACE_A".to_string()),
                source_native_id: None,
                handshake_ref: "hs_a".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap();
    mgr.finish(
        l_sp1,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: Some(86400.0),
        },
    )
    .unwrap();

    // Same agent & subject_key in space_b MUST NOT reuse S_SPACE_A!
    let Admission::Granted(l_sp2) = mgr
        .acquire(&make_intent("t_sp2", "space_b", "ag1", Some("work/1"), TurnClass::BackgroundWork, None))
        .unwrap()
    else {
        panic!("expected granted");
    };
    assert_eq!(l_sp2.mode, SessionMode::Fresh, "different space must get Fresh session, never cross-space reuse");
    mgr.finish(
        l_sp2,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: None,
        },
    )
    .unwrap();

    // Verify SessionCapacityPort trait works cleanly
    let port: &dyn SessionCapacityPort = &mgr;
    let res = port
        .try_reserve(&crate::execution::ports::CapacityRequest {
            turn_id: "cap_t1".to_string(),
            space_id: "space_a".to_string(),
            agent_id: "ag1".to_string(),
            task_key: Some("work/9".to_string()),
            session_id: "sess_9".to_string(),
            ready_at: 3001.0,
        })
        .unwrap();
    match res {
        crate::execution::ports::Reservation::Held { turn_id, fence } => {
            port.release(&turn_id, fence);
        }
        other => panic!("expected Held, got {:?}", other),
    }
}

#[test]
fn p0_b_safe_to_yield_borrow_preemption_and_promotion_on_normal_release() {
    let db = Database::open_in_memory().unwrap();
    let limits = CapacityLimits {
        global_max: 2,
        default_per_agent_max: 3,
        direct_reply_reservation: 1,
        agent_overrides: BTreeMap::new(),
    };
    let mgr = SessionManager::new(db, Arc::new(ConstClock(5000.0)), "boot_1", limits);

    // 1. Background task 1 occupies the normal background slot
    let Admission::Granted(l_bg1) = mgr
        .acquire(&make_intent("bg1", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, Some(SessionMode::Fresh)))
        .unwrap()
    else {
        panic!("bg1 should be granted");
    };
    assert!(!l_bg1.borrowed_reserved_slot);

    // 2. Non-yieldable background task 2 CANNOT borrow the reserved chat slot
    let blocked = mgr
        .acquire(&make_intent("bg2_unsafe", "sp1", "ag2", Some("work/2"), TurnClass::BackgroundWork, Some(SessionMode::Fresh)))
        .unwrap();
    assert!(matches!(blocked, Admission::Queued(WaitReason::GlobalLimit)));
    mgr.coordinator().cancel_waiter("bg2_unsafe");

    // 3. `safe_to_yield = true` background task borrows the reserved slot when 0 DirectReply waiters exist
    let mut safe_intent = make_intent("bg_safe", "sp1", "ag2", Some("work/3"), TurnClass::BackgroundWork, Some(SessionMode::Fresh));
    safe_intent.safe_to_yield = true;
    let Admission::Granted(l_safe) = mgr.acquire(&safe_intent).unwrap() else {
        panic!("safe_to_yield task should borrow reserved slot");
    };
    assert!(l_safe.borrowed_reserved_slot);
    assert!(!l_safe.yield_token.is_cancelled());

    // 4. DirectReply arrives while both slots are full -> immediately transitions borrower to Yielding + cancels yield_token!
    let chat_intent = make_intent("chat_1", "sp1", "ag1", None, TurnClass::DirectReply, Some(SessionMode::Fresh));
    let chat_res = mgr.acquire(&chat_intent).unwrap();
    assert!(matches!(chat_res, Admission::Queued(WaitReason::GlobalLimit)));
    assert_eq!(mgr.coordinator().lease_state("bg_safe"), Some(LeaseState::Yielding));
    assert!(l_safe.yield_token.is_cancelled(), "yield_token must fire immediately on DirectReply arrival");

    // 5. Normal slot bg1 finishes BEFORE bg_safe completes yield -> bg_safe is promoted back to normal slot & yield cancelled!
    mgr.finish(
        l_bg1,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: None,
        },
    )
    .unwrap();
    assert_eq!(mgr.coordinator().is_borrowed_reserved("bg_safe"), Some(false));
    assert_eq!(mgr.coordinator().lease_state("bg_safe"), Some(LeaseState::Active));

    // And now DirectReply immediately takes the freed slot while bg_safe keeps running uninterrupted!
    let Admission::Granted(l_chat) = mgr.acquire(&chat_intent).unwrap() else {
        panic!("chat_1 should now be granted immediately");
    };
    assert_eq!(mgr.coordinator().active_count(), 2);

    for lease in [l_safe, l_chat] {
        mgr.finish(
            lease,
            TurnEnd {
                confirmed_stopped: true,
                status: "done".to_string(),
                native_turn_id: None,
                end_evidence_ref: None,
                result_ref: None,
                extend_expiry_secs: None,
            },
        )
        .unwrap();
    }
}

#[test]
fn p0_b_handoff_turn_atomic_peak_one_and_direct_reply_preemption() {
    let db = Database::open_in_memory().unwrap();
    let limits = CapacityLimits {
        global_max: 1,
        default_per_agent_max: 1,
        direct_reply_reservation: 1,
        agent_overrides: BTreeMap::new(),
    };
    let mgr = SessionManager::new(db, Arc::new(ConstClock(6000.0)), "boot_1", limits);

    // 1. Acquire turn 1 at global_max=1
    let Admission::Granted(mut l1) = mgr
        .acquire(&make_intent("h1", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, Some(SessionMode::Fresh)))
        .unwrap()
    else {
        panic!("h1 granted");
    };
    let _ = mgr
        .record_session(
            &mut l1,
            &OpenedSession {
                observed_mode: Mode::Fresh,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S_HANDOFF".to_string()),
                source_native_id: None,
                handshake_ref: "hs_h1".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap();

    // 2. Atomic handoff to h2 when no higher-priority waiter exists -> swaps in 1 critical section, peak=1!
    let mut h2_intent = make_intent("h2", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, None);
    h2_intent.first_ready_at = Some(6001.0);
    let HandoffResult::Continued(l2) = mgr
        .handoff_turn(
            l1,
            TurnEnd {
                confirmed_stopped: true,
                status: "done".to_string(),
                native_turn_id: None,
                end_evidence_ref: None,
                result_ref: None,
                extend_expiry_secs: None,
            },
            &h2_intent,
        )
        .unwrap()
    else {
        panic!("h2 should win handoff atomically");
    };
    assert_eq!(mgr.coordinator().active_count(), 1);
    assert_eq!(l2.mode, SessionMode::Resume("S_HANDOFF".to_string()));

    // 3. A DirectReply arrives and queues behind h2; when h2 hands off to h3, DirectReply MUST win!
    let chat_intent = make_intent("chat_preempt", "sp1", "ag1", None, TurnClass::DirectReply, Some(SessionMode::Fresh));
    assert!(matches!(
        mgr.acquire(&chat_intent).unwrap(),
        Admission::Queued(WaitReason::GlobalLimit)
    ));

    let mut h3_intent = make_intent("h3", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, None);
    h3_intent.first_ready_at = Some(6002.0);
    let handoff2 = mgr
        .handoff_turn(
            l2,
            TurnEnd {
                confirmed_stopped: true,
                status: "done".to_string(),
                native_turn_id: None,
                end_evidence_ref: None,
                result_ref: None,
                extend_expiry_secs: None,
            },
            &h3_intent,
        )
        .unwrap();
    match handoff2 {
        HandoffResult::Yielded { woken_turn_id, .. } => {
            assert_eq!(woken_turn_id.as_deref(), Some("chat_preempt"));
        }
        other => panic!("expected Yielded to chat_preempt, got {:?}", other),
    }
    assert_eq!(mgr.coordinator().active_count(), 0);
}

#[test]
fn p0_b_24h_ttl_extension_replay_idempotency_shared_ref_protection_and_imported_zero_deletes() {
    let db = Database::open_in_memory().unwrap();
    let clock = Arc::new(MutableClock::new(10_000.0));
    let mgr = SessionManager::new(db.clone(), clock.clone(), "boot_1", CapacityLimits::default());

    // 1. Complete a managed session turn with native_id = "S_MANAGED"
    let Admission::Granted(mut l1) = mgr
        .acquire(&make_intent("t_m1", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, None))
        .unwrap()
    else {
        panic!("expected granted");
    };
    let managed_session_id = l1.session_id.clone();
    let managed_ref_id = l1.ref_id.clone();
    let _ = mgr
        .record_session(
            &mut l1,
            &OpenedSession {
                observed_mode: Mode::Fresh,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S_MANAGED".to_string()),
                source_native_id: None,
                handshake_ref: "hs_m1".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap();
    mgr.finish(
        l1,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: None,
        },
    )
    .unwrap();

    // 2. Delivery stamps 24h TTL (`10_000 + 86_400 = 96_400`). Replaying delivery at t=20_000 MUST NOT extend!
    db.write_tx(|tx| {
        let n = mgr.mark_delivered_session_ttl_in_tx(tx, "sp1", "work", "wo_1", 10_000.0)?;
        assert_eq!(n, 1);
        Ok(())
    })
    .unwrap();
    db.write_tx(|tx| {
        let n = mgr.mark_delivered_session_ttl_in_tx(tx, "sp1", "work", "wo_1", 20_000.0)?;
        assert_eq!(n, 0, "delivery replay must NOT extend already-stamped 24h TTL");
        Ok(())
    })
    .unwrap();

    let exp_after_deliver: f64 = db
        .read_snapshot(|tx| {
            Ok(tx.query_row(
                "SELECT expires_at FROM one_session_refs WHERE ref_id = ?1",
                params![managed_ref_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(exp_after_deliver, 10_000.0 + POST_DELIVERY_SESSION_TTL_SECS);

    // 3. Reusing the session BEFORE expiry (at t=96_000) and finishing AFTER expiry (t=97_000)
    //    succeeds cleanly across the expiry boundary AND extends TTL to `97_000 + 86_400`!
    clock.set(96_000.0);
    let Admission::Granted(mut l2) = mgr
        .acquire(&make_intent("t_m2", "sp1", "ag1", Some("work/1"), TurnClass::BackgroundWork, None))
        .unwrap()
    else {
        panic!("pre-expiry checkout should succeed");
    };
    assert_eq!(l2.mode, SessionMode::Resume("S_MANAGED".to_string()));
    let _ = mgr
        .record_session(
            &mut l2,
            &OpenedSession {
                observed_mode: Mode::Resume,
                provider_scope: "claude:acct_1".to_string(),
                native_id: Some("S_MANAGED".to_string()),
                source_native_id: None,
                handshake_ref: "hs_m2".to_string(),
                process: None,
                remote_job_id: None,
            },
        )
        .unwrap();

    // Advance past old expiry while t_m2 is in flight -> sweep MUST protect it (0 deletes)!
    clock.set(97_000.0);
    let delete_calls = AtomicUsize::new(0);
    let sweep_inflight = mgr
        .sweep_expired_sessions(|_, _| {
            delete_calls.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })
        .unwrap();
    assert_eq!(sweep_inflight.cleaned_managed_sessions, 0);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

    // Finish cross-expiry turn -> extends TTL to `97_000 + 86_400`
    mgr.finish(
        l2,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: Some(POST_DELIVERY_SESSION_TTL_SECS),
        },
    )
    .unwrap();
    let exp_extended: f64 = db
        .read_snapshot(|tx| {
            Ok(tx.query_row(
                "SELECT expires_at FROM one_session_refs WHERE ref_id = ?1",
                params![managed_ref_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(exp_extended, 97_000.0 + POST_DELIVERY_SESSION_TTL_SECS);

    // 4. Shared-ref protection: add a second unexpired ref sharing `managed_session_id`
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO one_session_refs
                (ref_id, session_id, space_id, owner_kind, owner_id, agent_id, responsibility,
                 subject_key, access_json, revision, expires_at, revoked_at, last_used_at)
             VALUES ('osref_shared_live', ?1, 'sp1', 'work', 'wo_shared', 'ag1', 'dev',
                     'sub_shared', '{}', 1, ?2, NULL, 97000.0)",
            params![managed_session_id, 500_000.0],
        )?;
        Ok(())
    })
    .unwrap();

    // Advance past first ref expiry (`200_000`), but before shared ref expiry (`500_000`)!
    clock.set(200_000.0);
    let sweep_shared = mgr
        .sweep_expired_sessions(|_, _| {
            delete_calls.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })
        .unwrap();
    assert_eq!(sweep_shared.shared_ref_protected_sessions, 1);
    assert_eq!(sweep_shared.cleaned_managed_sessions, 0);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

    // 5. Add an imported (`managed = 0`) expired session -> sweep unlinks with 0 native delete calls!
    let imported_sid = db
        .write_tx(|tx| {
            let (sid, _) = create_imported_session_and_ref_in_tx(
                tx,
                "sp1",
                "room",
                "room_imp",
                "ag1",
                "chat",
                "sub_imp",
                "claude:acct_1",
                "S_IMPORTED_EXT",
                &sample_env("claude"),
                &sample_grant(),
                Some(150_000.0),
                100_000.0,
            )?;
            Ok(sid)
        })
        .unwrap();

    // Advance past ALL refs (`600_000`) -> imported unlinks with 0 native deletes; managed deletes native once!
    clock.set(600_000.0);
    let mut deleted_native_ids = Vec::new();
    let sweep_final = mgr
        .sweep_expired_sessions(|_scope, nid| {
            deleted_native_ids.push(nid.to_string());
            Ok(true)
        })
        .unwrap();
    assert_eq!(sweep_final.unlinked_imported_sessions, 1);
    assert_eq!(sweep_final.cleaned_managed_sessions, 1);
    assert_eq!(deleted_native_ids, vec!["S_MANAGED".to_string()]);

    let states: (String, String) = db
        .read_snapshot(|tx| {
            let s1: String = tx.query_row(
                "SELECT state FROM one_sessions WHERE session_id = ?1",
                params![managed_session_id],
                |r| r.get(0),
            )?;
            let s2: String = tx.query_row(
                "SELECT state FROM one_sessions WHERE session_id = ?1",
                params![imported_sid],
                |r| r.get(0),
            )?;
            Ok((s1, s2))
        })
        .unwrap();
    assert_eq!(states, ("retired".to_string(), "retired".to_string()));
}

#[test]
fn n_p2_01_context_window_rollover_and_non_resumable_builtin_ollama_fresh_policy() {
    assert!(!provider_supports_native_resume("builtin"));
    assert!(!provider_supports_native_resume("ollama"));
    assert!(provider_supports_native_resume("claude_code"));
    assert!(provider_supports_native_resume("codex"));

    let summary_in = SummaryBundleInput {
        goal: "Ship P0-B concurrency".to_string(),
        constraints: vec!["Zero regression".to_string()],
        current_assignment: "Unit A".to_string(),
        approved_artifacts: vec!["spec.md@v2".to_string()],
        checkpoint_refs: vec!["cp_1".to_string()],
        open_issues: vec![],
        feedback: Some("Tighten edge cases".to_string()),
    };

    // 1. Over context window -> automatic rollover to FreshWithSummary (0 extra LLM calls!)
    let dec = evaluate_context_decision(
        &ContextBudgetInput {
            supports_session_resume: true,
            has_reusable_session: true,
            session_expired: false,
            authorization_matches: true,
            explicit_fresh: false,
            current_context_tokens: 180_000,
            estimated_input_tokens: 15_000,
            tool_result_reserve_tokens: 8_000,
            output_reserve_tokens: 4_000,
            model_context_window: Some(200_000),
        },
        &summary_in,
    );
    match dec {
        ContextDecision::FreshWithSummary { reason, bundle } => {
            assert_eq!(reason, ContextRolloverReason::ContextWindowExceeded);
            assert!(bundle.rendered_markdown.contains("Ship P0-B concurrency"));
            assert!(bundle.rendered_markdown.contains("spec.md@v2"));
        }
        other => panic!("expected FreshWithSummary, got {:?}", other),
    }

    // 2. Even fresh exceeds window -> NarrowScopeRequired
    let narrow = evaluate_context_decision(
        &ContextBudgetInput {
            supports_session_resume: true,
            has_reusable_session: false,
            session_expired: false,
            authorization_matches: true,
            explicit_fresh: false,
            current_context_tokens: 0,
            estimated_input_tokens: 25_000,
            tool_result_reserve_tokens: 5_000,
            output_reserve_tokens: 4_000,
            model_context_window: Some(32_000),
        },
        &summary_in,
    );
    assert!(matches!(narrow, ContextDecision::NarrowScopeRequired { .. }));

    // 3. Builtin/Ollama SessionManager turns ALWAYS force Fresh and retire cleanly on finish (0 24h TTL / 0 deletes)
    let db = Database::open_in_memory().unwrap();
    let mgr = SessionManager::new(db.clone(), Arc::new(ConstClock(1000.0)), "boot_1", CapacityLimits::default());
    let mut ollama_intent = make_intent("t_ol1", "sp1", "ag_ol", Some("work/ol"), TurnClass::BackgroundWork, None);
    ollama_intent.environment = sample_env("ollama");
    let Admission::Granted(l_ol) = mgr.acquire(&ollama_intent).unwrap() else {
        panic!("ollama turn granted");
    };
    assert_eq!(l_ol.mode, SessionMode::Fresh);
    let ol_sid = l_ol.session_id.clone();
    mgr.finish(
        l_ol,
        TurnEnd {
            confirmed_stopped: true,
            status: "done".to_string(),
            native_turn_id: None,
            end_evidence_ref: None,
            result_ref: None,
            extend_expiry_secs: Some(POST_DELIVERY_SESSION_TTL_SECS),
        },
    )
    .unwrap();
    let ol_state: String = db
        .read_snapshot(|tx| {
            Ok(tx.query_row(
                "SELECT state FROM one_sessions WHERE session_id = ?1",
                params![ol_sid],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(ol_state, "retired", "non-resumable ollama session must retire immediately with 0 24h TTL");
}
