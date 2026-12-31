use rusqlite::Transaction;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

use crate::execution::ports::{CapacityRequest, Clock, Reservation, SessionCapacityPort};
use crate::execution::wire::Mode;
use crate::infra::sqlite::db::Database;
use crate::sessions::context::provider_supports_native_resume;
use crate::sessions::coordinator::{
    CapacityLimits, CoordinatorHandoffOutcome, LeaseState, ProviderActivityEntry, ReserveOutcome,
    ReserveParams, SessionCoordinator,
};
use crate::sessions::lease::{
    Admission, CheckingSignal, HandoffResult, OpenedSession, RefChange, SendPermit, SessionLease,
    SessionMode, TurnClass, TurnEnd, TurnIntent, WaitReason,
};
use crate::sessions::store::{self, ExpiredSessionClaim};
use crate::shared::error::{AppError, AppResult};

/// Summary returned by [`SessionManager::sweep_expired_sessions`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepExpiredReport {
    pub inspected_sessions: usize,
    pub cleaned_managed_sessions: usize,
    pub unlinked_imported_sessions: usize,
    pub shared_ref_protected_sessions: usize,
    pub unknown_cleanup_sessions: usize,
    pub skipped_busy_or_active: usize,
}

/// RAII guard enforcing single-active in-memory cleanup exclusion per `session_id` (3.1).
struct CleaningSessionGuard {
    set: Arc<Mutex<HashSet<String>>>,
    session_id: String,
}

impl Drop for CleaningSessionGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.set.lock() {
            g.remove(&self.session_id);
        }
    }
}

/// Unified platform SessionManager owning session identity selection, in-memory exclusivity/quotas,
/// strict pre-send handshake verification, safe abnormal-drop checking recovery, atomic turn
/// handoff, 24h post-delivery TTL governance, and expired session cleanup (3.1 / D85 / D87 / P0-B).
#[derive(Clone)]
pub struct SessionManager {
    db: Database,
    coordinator: Arc<SessionCoordinator>,
    clock: Arc<dyn Clock>,
    owner_instance: String,
    checking_tx: mpsc::UnboundedSender<CheckingSignal>,
    cleaning_sessions: Arc<Mutex<HashSet<String>>>,
}

impl SessionManager {
    pub fn new(
        db: Database,
        clock: Arc<dyn Clock>,
        owner_instance: impl Into<String>,
        limits: CapacityLimits,
    ) -> Self {
        let coordinator = Arc::new(SessionCoordinator::new(limits));
        let (checking_tx, mut checking_rx) = mpsc::unbounded_channel::<CheckingSignal>();

        // Background supervisor draining non-blocking Drop -> Checking signals (P0-9)
        let coord_for_drop = coordinator.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                while let Some(sig) = checking_rx.recv().await {
                    coord_for_drop.mark_checking(&sig);
                }
            });
        } else {
            // Sync/non-Tokio test fallback thread so Drop still transitions leases to `checking`!
            let _ = std::thread::Builder::new()
                .name("one-session-drop-supervisor".to_string())
                .spawn(move || {
                    while let Some(sig) = checking_rx.blocking_recv() {
                        coord_for_drop.mark_checking(&sig);
                    }
                });
        }

        Self {
            db,
            coordinator,
            clock,
            owner_instance: owner_instance.into(),
            checking_tx,
            cleaning_sessions: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn coordinator(&self) -> &Arc<SessionCoordinator> {
        &self.coordinator
    }

    pub fn owner_instance(&self) -> &str {
        &self.owner_instance
    }

    pub fn now_unix_seconds(&self) -> f64 {
        self.clock.unix_seconds()
    }

    /// Refresh two-tier concurrency limits live after settings or agent override updates.
    /// Returns the ordered list of newly admissible waiting `turn_id`s to wake immediately.
    pub fn update_limits(&self, limits: CapacityLimits) -> Vec<String> {
        self.coordinator.update_limits(limits)
    }

    pub fn activity_snapshot(&self) -> Vec<ProviderActivityEntry> {
        self.coordinator.activity_snapshot()
    }

    /// Rebuild `checking` holds on Core startup from unresolved `provider_turn` rows across all spaces (D87).
    pub fn recover_checking_leases_on_startup(&self) -> AppResult<usize> {
        let unresolved = self
            .db
            .read_snapshot(|tx| store::scan_unresolved_provider_turns_in_tx(tx))?;
        let count = unresolved.len();
        for (turn_id, space_id, session_id, agent_id, fence, task_key) in unresolved {
            self.coordinator.restore_checking_hold(
                turn_id, fence, space_id, session_id, agent_id, task_key,
            );
        }
        Ok(count)
    }

    /// Resolve session mode + DB row `(session_id, ref_id, ref_rev, mode, native_id, fork_source_id)`
    /// strictly within `intent.space_id` while enforcing `N-P2-01` non-resume provider rules.
    fn resolve_session_target(
        &self,
        intent: &TurnIntent,
        provider_scope: &str,
        now: f64,
    ) -> AppResult<(String, String, i64, SessionMode, Option<String>, Option<String>)> {
        // N-P2-01 rule 4: stateless providers (`builtin` / `ollama`) ALWAYS use `Fresh` with 0 native resume!
        if !provider_supports_native_resume(&intent.environment.provider_id) {
            return self.db.write_tx(|tx| {
                let (sid, rid, rrev) =
                    store::create_session_and_ref_in_tx(tx, intent, provider_scope, None, now)?;
                Ok((sid, rid, rrev, SessionMode::Fresh, None, None))
            });
        }

        match &intent.preferred_mode {
            Some(SessionMode::Fresh) => self.db.write_tx(|tx| {
                let (sid, rid, rrev) =
                    store::create_session_and_ref_in_tx(tx, intent, provider_scope, None, now)?;
                Ok((sid, rid, rrev, SessionMode::Fresh, None, None))
            }),
            Some(SessionMode::Fork(source_native)) => self.db.write_tx(|tx| {
                let (sid, rid, rrev) =
                    store::create_session_and_ref_in_tx(tx, intent, provider_scope, None, now)?;
                Ok((
                    sid,
                    rid,
                    rrev,
                    SessionMode::Fork(source_native.clone()),
                    None,
                    Some(source_native.clone()),
                ))
            }),
            Some(SessionMode::Resume(explicit_native)) => {
                let existing = self.db.read_snapshot(|tx| {
                    store::find_reusable_session_in_tx(
                        tx,
                        &intent.space_id,
                        &intent.agent_id,
                        &intent.responsibility,
                        &intent.subject_key,
                        provider_scope,
                        &intent.environment,
                        now,
                    )
                })?;
                if let Some(cand) = existing {
                    if cand.native_id.as_deref() == Some(explicit_native.as_str()) {
                        let new_rev = self.db.write_tx(|tx| {
                            store::update_ref_access_in_tx(tx, &cand.ref_id, &intent.grant, now)
                        })?;
                        Ok((
                            cand.session_id,
                            cand.ref_id,
                            new_rev,
                            SessionMode::Resume(explicit_native.clone()),
                            cand.native_id,
                            None,
                        ))
                    } else {
                        Err(AppError::conflict("session.resume_candidate_mismatch"))
                    }
                } else {
                    Err(AppError::not_found("session.resume_candidate_not_found"))
                }
            }
            None => {
                // Automatic selection: reuse compatible non-expired session in same space/subject, else Fresh
                let cand = self.db.read_snapshot(|tx| {
                    store::find_reusable_session_in_tx(
                        tx,
                        &intent.space_id,
                        &intent.agent_id,
                        &intent.responsibility,
                        &intent.subject_key,
                        provider_scope,
                        &intent.environment,
                        now,
                    )
                })?;
                if let Some(c) = cand {
                    if let Some(native) = c.native_id.clone() {
                        let new_rev = self.db.write_tx(|tx| {
                            store::update_ref_access_in_tx(tx, &c.ref_id, &intent.grant, now)
                        })?;
                        return Ok((
                            c.session_id,
                            c.ref_id,
                            new_rev,
                            SessionMode::Resume(native.clone()),
                            Some(native),
                            None,
                        ));
                    }
                }
                self.db.write_tx(|tx| {
                    let (sid, rid, rrev) =
                        store::create_session_and_ref_in_tx(tx, intent, provider_scope, None, now)?;
                    Ok((sid, rid, rrev, SessionMode::Fresh, None, None))
                })
            }
        }
    }

    /// Acquire an exclusive `SessionLease` + durable `pending` `provider_turn` record (D87 / 3.1 / P0-B).
    pub fn acquire(&self, intent: &TurnIntent) -> AppResult<Admission> {
        let now = self.clock.unix_seconds();
        let provider_scope = format!(
            "{}:{}",
            intent.environment.provider_id, intent.environment.account_ref
        );
        let ready_at = intent.first_ready_at.unwrap_or(now);

        // 1. Resolve session mode & candidate strictly within space_id
        let (session_id, ref_id, ref_rev, mode, native_id, fork_source_id) =
            self.resolve_session_target(intent, &provider_scope, now)?;

        // If an expired cleanup sweep currently holds this session in memory, treat as busy.
        if self
            .cleaning_sessions
            .lock()
            .expect("cleaning_sessions lock poisoned")
            .contains(&session_id)
        {
            return Ok(Admission::Queued(WaitReason::SessionBusy));
        }

        // 2. Short critical section: reserve in-memory session exclusivity + two-tier limits
        let reserve = self.coordinator.try_reserve(ReserveParams {
            turn_id: intent.turn_id.clone(),
            space_id: intent.space_id.clone(),
            session_id: session_id.clone(),
            provider_scope: provider_scope.clone(),
            native_id,
            agent_id: intent.agent_id.clone(),
            task_key: intent.task_key.clone(),
            class: intent.class,
            safe_to_yield: intent.safe_to_yield,
            first_ready_at: ready_at,
            unblocks: intent.unblocks.clone(),
        });

        let (fence, borrowed_reserved_slot, yield_token) = match reserve {
            ReserveOutcome::Reserved {
                fence,
                borrowed_reserved_slot,
                yield_token,
            }
            | ReserveOutcome::AlreadyActive {
                fence,
                borrowed_reserved_slot,
                yield_token,
            } => (fence, borrowed_reserved_slot, yield_token),
            ReserveOutcome::Checking { turn_id } => return Ok(Admission::Reconcile(turn_id)),
            ReserveOutcome::Queued { reason, .. } => return Ok(Admission::Queued(reason)),
        };

        // 3. Persist pending `provider_turn` outside coordinator lock; roll back in-memory hold on failure!
        let persisted = self.db.write_tx(|tx| {
            store::record_provider_turn_pending_in_tx(
                tx,
                intent,
                &session_id,
                &ref_id,
                ref_rev,
                mode.wire_mode(),
                fork_source_id.clone(),
                &self.owner_instance,
                fence,
                &provider_scope,
                now,
            )
        });

        match persisted {
            Ok(true) => {
                let slot_key = format!(
                    "slot:one:{}:{}:{}",
                    intent.space_id, provider_scope, session_id
                );
                Ok(Admission::Granted(SessionLease::new(
                    session_id,
                    ref_id,
                    ref_rev,
                    intent.turn_id.clone(),
                    fence,
                    slot_key,
                    mode,
                    intent.space_id.clone(),
                    self.owner_instance.clone(),
                    provider_scope,
                    1,
                    borrowed_reserved_slot,
                    yield_token,
                    self.checking_tx.clone(),
                )))
            }
            Ok(false) => {
                self.coordinator.release(&intent.turn_id, fence);
                Ok(Admission::Queued(WaitReason::SessionBusy))
            }
            Err(err) => {
                self.coordinator.release(&intent.turn_id, fence);
                Err(err)
            }
        }
    }

    /// Atomic continuous-turn handoff (`N-P1-03`):
    /// 1. Settles `old_lease` in SQLite (if not confirmed stopped or status == `"unknown"`, keeps it
    ///    in `checking` and returns `HandoffResult::Checking`).
    /// 2. Inside ONE short `SessionCoordinator` critical section, verifies `(old_turn_id, old_fence)`,
    ///    releases the old slot, and re-runs `execution::capacity::select_next_admissible` against
    ///    ALL waiting candidates + `next_intent`.
    /// 3. If `next_intent` wins, swaps straight into a new reservation (peak occupancy = 1) and
    ///    persists the new `pending` `provider_turn`.
    /// 4. If another higher-priority waiter (e.g. `DirectReply` or earlier independent child `C`)
    ///    wins, queues `next_intent` and returns `HandoffResult::Yielded { woken_turn_id }`.
    pub fn handoff_turn(
        &self,
        mut old_lease: SessionLease,
        old_end: TurnEnd,
        next_intent: &TurnIntent,
    ) -> AppResult<HandoffResult> {
        let now = self.clock.unix_seconds();
        let old_settled = self.db.write_tx(|tx| {
            store::finish_provider_turn_in_tx(
                tx,
                &old_lease.turn_id,
                &old_lease.space_id,
                &old_lease.ref_id,
                &old_lease.owner_instance,
                old_lease.fence,
                &old_end,
                now,
            )
        })?;

        old_lease.mark_finished();
        if !old_settled || !old_end.confirmed_stopped || old_end.status == "unknown" {
            self.coordinator.mark_checking(&CheckingSignal {
                turn_id: old_lease.turn_id.clone(),
                session_id: old_lease.session_id.clone(),
                fence: old_lease.fence,
                space_id: old_lease.space_id.clone(),
                owner_instance: old_lease.owner_instance.clone(),
            });
            return Ok(HandoffResult::Checking {
                old_turn_id: old_lease.turn_id.clone(),
            });
        }

        let provider_scope = format!(
            "{}:{}",
            next_intent.environment.provider_id, next_intent.environment.account_ref
        );
        let ready_at = next_intent.first_ready_at.unwrap_or(now);

        // Reuse the same session if eligible, otherwise resolve via standard policy.
        let (session_id, ref_id, ref_rev, mode, native_id, fork_source_id) =
            self.resolve_session_target(next_intent, &provider_scope, now)?;

        let outcome = self.coordinator.handoff_turn(
            &old_lease.turn_id,
            old_lease.fence,
            ReserveParams {
                turn_id: next_intent.turn_id.clone(),
                space_id: next_intent.space_id.clone(),
                session_id: session_id.clone(),
                provider_scope: provider_scope.clone(),
                native_id,
                agent_id: next_intent.agent_id.clone(),
                task_key: next_intent.task_key.clone(),
                class: next_intent.class,
                safe_to_yield: next_intent.safe_to_yield,
                first_ready_at: ready_at,
                unblocks: next_intent.unblocks.clone(),
            },
        );

        let (fence, borrowed_reserved_slot, yield_token) = match outcome {
            CoordinatorHandoffOutcome::OldFenceMismatch => {
                return Err(AppError::conflict("session.handoff_fence_mismatch"));
            }
            CoordinatorHandoffOutcome::YieldedToWaiter {
                winner_turn_id,
                wait_reason,
            } => {
                return Ok(HandoffResult::Yielded {
                    reason: wait_reason,
                    woken_turn_id: Some(winner_turn_id),
                });
            }
            CoordinatorHandoffOutcome::Queued { reason } => {
                return Ok(HandoffResult::Yielded {
                    reason,
                    woken_turn_id: None,
                });
            }
            CoordinatorHandoffOutcome::GrantedNext {
                fence,
                borrowed_reserved_slot,
                yield_token,
            } => (fence, borrowed_reserved_slot, yield_token),
        };

        let persisted = self.db.write_tx(|tx| {
            store::record_provider_turn_pending_in_tx(
                tx,
                next_intent,
                &session_id,
                &ref_id,
                ref_rev,
                mode.wire_mode(),
                fork_source_id.clone(),
                &self.owner_instance,
                fence,
                &provider_scope,
                now,
            )
        });

        match persisted {
            Ok(true) => {
                let slot_key = format!(
                    "slot:one:{}:{}:{}",
                    next_intent.space_id, provider_scope, session_id
                );
                Ok(HandoffResult::Continued(SessionLease::new(
                    session_id,
                    ref_id,
                    ref_rev,
                    next_intent.turn_id.clone(),
                    fence,
                    slot_key,
                    mode,
                    next_intent.space_id.clone(),
                    self.owner_instance.clone(),
                    provider_scope,
                    1,
                    borrowed_reserved_slot,
                    yield_token,
                    self.checking_tx.clone(),
                )))
            }
            Ok(false) => {
                self.coordinator.release(&next_intent.turn_id, fence);
                Ok(HandoffResult::Yielded {
                    reason: WaitReason::SessionBusy,
                    woken_turn_id: None,
                })
            }
            Err(err) => {
                self.coordinator.release(&next_intent.turn_id, fence);
                Err(err)
            }
        }
    }

    /// Strict pre-send handshake verification (P0-8 / A229 / A277):
    /// Rejects Fork returning source ID, Resume changing ID, mode mismatch, or native ID collision
    /// BEFORE committing `pending -> sent` and issuing the one-shot `SendPermit`!
    pub fn record_session(
        &self,
        lease: &mut SessionLease,
        opened: &OpenedSession,
    ) -> AppResult<SendPermit> {
        if opened.provider_scope != lease.provider_scope {
            return Err(AppError::conflict("session.provider_scope_mismatch"));
        }
        let observed_native = opened
            .native_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match &lease.mode {
            SessionMode::Resume(expected_native) => {
                if opened.observed_mode != Mode::Resume {
                    return Err(AppError::conflict("session.mode_mismatch"));
                }
                if observed_native != Some(expected_native.as_str()) {
                    return Err(AppError::conflict("session.resume_native_id_changed"));
                }
            }
            SessionMode::Fork(source_native) => {
                if opened.observed_mode != Mode::Fork {
                    return Err(AppError::conflict("session.mode_mismatch"));
                }
                let Some(new_native) = observed_native else {
                    return Err(AppError::conflict("session.fork_missing_new_id"));
                };
                if new_native == source_native {
                    // Critical P0-8 guard: Fork returned source S1 -> reject immediately, protect S1!
                    return Err(AppError::conflict("session.fork_returned_source_id"));
                }
            }
            SessionMode::Fresh => {
                if opened.observed_mode != Mode::Fresh {
                    return Err(AppError::conflict("session.mode_mismatch"));
                }
            }
        }

        // Bind observed native_id in memory first (prevents two concurrent active turns claiming same native_id)
        self.coordinator
            .bind_native_id_and_activate(
                &lease.turn_id,
                lease.fence,
                &lease.provider_scope,
                observed_native,
            )
            .map_err(AppError::conflict)?;

        let now = self.clock.unix_seconds();
        let next_rev = self.db.write_tx(|tx| {
            store::commit_send_permit_in_tx(
                tx,
                &lease.turn_id,
                &lease.space_id,
                &lease.session_id,
                &lease.ref_id,
                lease.ref_rev,
                &lease.owner_instance,
                lease.fence,
                lease.operation_revision,
                &lease.provider_scope,
                opened,
                now,
            )
        })?;
        lease.operation_revision = next_rev;

        Ok(SendPermit::new(
            lease.turn_id.clone(),
            lease.session_id.clone(),
            lease.fence,
            observed_native.map(str::to_string),
            next_rev,
        ))
    }

    /// Commit turn completion evidence and release the matching in-memory lease ONLY after DB commit.
    /// Automatically retires sessions from non-resumable providers (`builtin` / `ollama`) with 0 TTL
    /// and 0 native delete calls (`N-P2-01`).
    pub fn finish(&self, mut lease: SessionLease, evidence: TurnEnd) -> AppResult<()> {
        let now = self.clock.unix_seconds();
        let provider_id = lease
            .provider_scope
            .split(':')
            .next()
            .unwrap_or_default()
            .to_string();
        let non_resumable = !provider_supports_native_resume(&provider_id);
        let mut effective_end = evidence;
        if non_resumable {
            effective_end.extend_expiry_secs = None;
        }

        let settled = self.db.write_tx(|tx| {
            let ok = store::finish_provider_turn_in_tx(
                tx,
                &lease.turn_id,
                &lease.space_id,
                &lease.ref_id,
                &lease.owner_instance,
                lease.fence,
                &effective_end,
                now,
            )?;
            if ok && non_resumable && effective_end.confirmed_stopped && effective_end.status != "unknown" {
                store::retire_non_resumable_session_in_tx(tx, &lease.session_id, &lease.ref_id, now)?;
            }
            Ok(ok)
        })?;

        lease.mark_finished();
        if settled && effective_end.confirmed_stopped && effective_end.status != "unknown" {
            self.coordinator.release(&lease.turn_id, lease.fence);
        } else {
            self.coordinator.mark_checking(&CheckingSignal {
                turn_id: lease.turn_id.clone(),
                session_id: lease.session_id.clone(),
                fence: lease.fence,
                space_id: lease.space_id.clone(),
                owner_instance: lease.owner_instance.clone(),
            });
        }
        Ok(())
    }

    /// Stamp initial 24-hour post-delivery TTL (`delivered_at + 86400s`) inside the caller's
    /// delivery transaction. Idempotent on replay: never extends already-stamped refs (3.1).
    pub fn mark_delivered_session_ttl_in_tx(
        &self,
        tx: &Transaction<'_>,
        space_id: &str,
        owner_kind: &str,
        owner_id: &str,
        delivered_at: f64,
    ) -> AppResult<usize> {
        store::mark_delivered_session_ttl_in_tx(tx, space_id, owner_kind, owner_id, delivered_at)
    }

    /// Sweep expired session references across all spaces (`3.1` cleanup state machine):
    /// 1. Acquires single-active in-memory exclusion per `session_id` (concurrent sweeps skip safely).
    /// 2. Verifies no active/reserved/yielding/checking lease holds `session_id`.
    /// 3. Transactionally re-checks unresolved `provider_turn` ops, fork-source protection, and
    ///    shared live refs before transitioning managed sessions `available -> cleaning`.
    /// 4. For `managed = 1`, calls `delete_native(provider_scope, native_id)` outside any DB lock
    ///    and settles `cleaning -> retired` (`done`) or `unknown`.
    /// 5. For `managed = 0` (imported), ONLY unlinks refs & retires — invokes `delete_native` 0 times!
    pub fn sweep_expired_sessions<F>(&self, mut delete_native: F) -> AppResult<SweepExpiredReport>
    where
        F: FnMut(&str, &str) -> AppResult<bool>,
    {
        let now = self.clock.unix_seconds();
        let candidates = self
            .db
            .read_snapshot(|tx| store::list_expired_cleanup_candidates_in_tx(tx, now))?;

        let mut report = SweepExpiredReport::default();

        for session_id in candidates {
            report.inspected_sessions += 1;

            // Single-active in-memory exclusion guard per session_id
            {
                let mut set = self
                    .cleaning_sessions
                    .lock()
                    .expect("cleaning_sessions lock poisoned");
                if !set.insert(session_id.clone()) {
                    report.skipped_busy_or_active += 1;
                    continue;
                }
            }
            let _guard = CleaningSessionGuard {
                set: self.cleaning_sessions.clone(),
                session_id: session_id.clone(),
            };

            if self.coordinator.has_active_session(&session_id) {
                report.skipped_busy_or_active += 1;
                continue;
            }

            let claim = self.db.write_tx(|tx| {
                store::claim_expired_session_cleanup_in_tx(tx, &session_id, &self.owner_instance, now)
            })?;

            match claim {
                ExpiredSessionClaim::Skipped => {
                    report.skipped_busy_or_active += 1;
                }
                ExpiredSessionClaim::SharedRefProtected { .. } => {
                    report.shared_ref_protected_sessions += 1;
                }
                ExpiredSessionClaim::ImportedUnlinked { .. } => {
                    report.unlinked_imported_sessions += 1;
                }
                ExpiredSessionClaim::ManagedNeedsDelete {
                    operation_id,
                    provider_scope,
                    native_id,
                    ..
                } => {
                    let (deleted_ok, proof_ref) = match native_id {
                        Some(ref nid) if !nid.trim().is_empty() => {
                            match delete_native(&provider_scope, nid) {
                                Ok(true) => (true, format!("native_deleted:{provider_scope}:{nid}")),
                                Ok(false) | Err(_) => (false, String::new()),
                            }
                        }
                        _ => (true, format!("no_native_id:{session_id}")),
                    };

                    let settle_ts = self.clock.unix_seconds();
                    self.db.write_tx(|tx| {
                        store::settle_session_cleanup_in_tx(
                            tx,
                            &operation_id,
                            &session_id,
                            deleted_ok,
                            &proof_ref,
                            settle_ts,
                        )
                    })?;

                    if deleted_ok {
                        report.cleaned_managed_sessions += 1;
                    } else {
                        report.unknown_cleanup_sessions += 1;
                    }
                }
            }
        }

        Ok(report)
    }

    /// Synchronous ref update inside caller's transaction (`3.1`).
    pub fn release_ref_in_tx(&self, tx: &Transaction<'_>, change: &RefChange) -> AppResult<()> {
        store::release_ref_in_tx(tx, change)
    }

    /// Explicitly complete reconciliation of a `checking` lease once confirmed stopped.
    pub fn resolve_checking_lease(&self, turn_id: &str, fence: i64) -> bool {
        if self.coordinator.lease_state(turn_id) == Some(LeaseState::Checking) {
            return self.coordinator.release(turn_id, fence);
        }
        false
    }
}

impl SessionCapacityPort for SessionManager {
    fn try_reserve(&self, request: &CapacityRequest) -> AppResult<Reservation> {
        match self.coordinator.try_reserve(ReserveParams {
            turn_id: request.turn_id.clone(),
            space_id: request.space_id.clone(),
            session_id: request.session_id.clone(),
            provider_scope: String::new(),
            native_id: None,
            agent_id: request.agent_id.clone(),
            task_key: request.task_key.clone(),
            class: if request.task_key.is_some() {
                TurnClass::BackgroundWork
            } else {
                TurnClass::DirectReply
            },
            safe_to_yield: false,
            first_ready_at: request.ready_at,
            unblocks: Vec::new(),
        }) {
            ReserveOutcome::Reserved { fence, .. } | ReserveOutcome::AlreadyActive { fence, .. } => {
                Ok(Reservation::Held {
                    turn_id: request.turn_id.clone(),
                    fence,
                })
            }
            ReserveOutcome::Checking { turn_id } => Ok(Reservation::Check { turn_id }),
            ReserveOutcome::Queued { reason, .. } => Ok(Reservation::Queue {
                reason: reason.as_str().to_string(),
            }),
        }
    }

    fn release(&self, turn_id: &str, fence: i64) {
        self.coordinator.release(turn_id, fence);
    }
}
