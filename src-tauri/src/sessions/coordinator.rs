use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::execution::capacity::{
    evaluate_candidate_admission, evaluate_yield_action, select_next_admissible, ActiveSlotView,
    AdmissionVerdict, CapacityCandidate, CapacityLimitsSpec, UnblockFact, YieldAction,
};
use crate::sessions::lease::{CheckingSignal, TurnClass, WaitReason};

/// Configurable two-tier concurrency limits (D75 / D76 / P0-B).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacityLimits {
    pub global_max: usize,
    pub default_per_agent_max: usize,
    pub direct_reply_reservation: usize,
    pub agent_overrides: BTreeMap<String, usize>,
}

impl Default for CapacityLimits {
    fn default() -> Self {
        Self {
            global_max: 10,
            default_per_agent_max: 3,
            direct_reply_reservation: 1,
            agent_overrides: BTreeMap::new(),
        }
    }
}

impl CapacityLimits {
    pub fn limit_for_agent(&self, agent_id: &str) -> usize {
        self.agent_overrides
            .get(agent_id)
            .copied()
            .unwrap_or(self.default_per_agent_max)
            .max(1)
    }

    pub fn as_spec(&self) -> CapacityLimitsSpec {
        CapacityLimitsSpec {
            global_max: self.global_max,
            default_per_agent_max: self.default_per_agent_max,
            direct_reply_reservation: self.direct_reply_reservation,
            agent_overrides: self.agent_overrides.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseState {
    Reserved,
    Active,
    Yielding,
    Checking,
}

#[derive(Debug, Clone)]
pub struct ActiveLeaseEntry {
    pub turn_id: String,
    pub fence: i64,
    pub space_id: String,
    pub session_id: String,
    pub provider_scope: String,
    pub native_id: Option<String>,
    pub agent_id: String,
    pub task_key: Option<String>,
    pub class: TurnClass,
    pub safe_to_yield: bool,
    pub borrowed_reserved_slot: bool,
    pub first_ready_at: f64,
    pub state: LeaseState,
    pub yield_token: CancellationToken,
}

impl ActiveLeaseEntry {
    fn as_slot_view(&self) -> ActiveSlotView {
        ActiveSlotView {
            turn_id: self.turn_id.clone(),
            space_id: self.space_id.clone(),
            session_id: self.session_id.clone(),
            native_key: self
                .native_id
                .as_ref()
                .map(|nid| (self.provider_scope.clone(), nid.clone())),
            agent_id: self.agent_id.clone(),
            task_key: self.task_key.clone(),
            is_direct_reply: self.class == TurnClass::DirectReply,
            safe_to_yield: self.safe_to_yield,
            borrowed_reserved_slot: self.borrowed_reserved_slot,
            is_yielding: self.state == LeaseState::Yielding,
            is_checking: self.state == LeaseState::Checking,
        }
    }
}

/// Read-only projection exported to `ProviderActivityHub` (T-P1-05: activity view has zero dispatch authority).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderActivityEntry {
    pub turn_id: String,
    pub fence: i64,
    pub space_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub state: LeaseState,
}

#[derive(Debug, Clone)]
pub struct ReserveParams {
    pub turn_id: String,
    pub space_id: String,
    pub session_id: String,
    pub provider_scope: String,
    pub native_id: Option<String>,
    pub agent_id: String,
    pub task_key: Option<String>,
    pub class: TurnClass,
    pub safe_to_yield: bool,
    pub first_ready_at: f64,
    pub unblocks: Vec<UnblockFact>,
}

impl ReserveParams {
    fn clean_native(&self) -> Option<String> {
        self.native_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    fn to_candidate(&self, effective_ready_at: f64) -> CapacityCandidate {
        let clean_native = self.clean_native();
        CapacityCandidate {
            turn_id: self.turn_id.clone(),
            space_id: self.space_id.clone(),
            session_id: self.session_id.clone(),
            native_key: clean_native.map(|nid| (self.provider_scope.clone(), nid)),
            agent_id: self.agent_id.clone(),
            task_key: self.task_key.clone(),
            is_direct_reply: self.class == TurnClass::DirectReply,
            safe_to_yield: self.safe_to_yield,
            first_ready_at: effective_ready_at,
            unblocks: self.unblocks.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ReserveOutcome {
    Reserved {
        fence: i64,
        borrowed_reserved_slot: bool,
        yield_token: CancellationToken,
    },
    AlreadyActive {
        fence: i64,
        borrowed_reserved_slot: bool,
        yield_token: CancellationToken,
    },
    Checking {
        turn_id: String,
    },
    Queued {
        reason: WaitReason,
        yield_requested_turn_id: Option<String>,
    },
}

/// Summary returned after releasing an active lease inside `SessionCoordinator`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseReport {
    pub released: bool,
    pub promoted_borrower_turn_id: Option<String>,
    pub next_admissible_turn_id: Option<String>,
}

/// Result of an atomic single-critical-section `handoff_turn` inside `SessionCoordinator` (N-P1-03).
#[derive(Debug, Clone)]
pub enum CoordinatorHandoffOutcome {
    OldFenceMismatch,
    GrantedNext {
        fence: i64,
        borrowed_reserved_slot: bool,
        yield_token: CancellationToken,
    },
    YieldedToWaiter {
        winner_turn_id: String,
        wait_reason: WaitReason,
    },
    Queued {
        reason: WaitReason,
    },
}

struct InnerState {
    limits: CapacityLimits,
    next_fence: i64,
    /// `turn_id -> ActiveLeaseEntry`
    by_turn: BTreeMap<String, ActiveLeaseEntry>,
    /// `session_id -> turn_id` (enforces exclusive One session ownership)
    by_session: BTreeMap<String, String>,
    /// `(provider_scope, native_id) -> turn_id` (enforces exclusive provider native session ownership)
    by_native: BTreeMap<(String, String), String>,
    /// `turn_id -> CapacityCandidate` (queued waiters preserving earliest `first_ready_at`)
    waiters: BTreeMap<String, CapacityCandidate>,
}

impl InnerState {
    fn active_views(&self) -> Vec<ActiveSlotView> {
        self.by_turn.values().map(ActiveLeaseEntry::as_slot_view).collect()
    }

    fn waiting_vec(&self) -> Vec<CapacityCandidate> {
        self.waiters.values().cloned().collect()
    }

    fn grant_entry(
        &mut self,
        req: ReserveParams,
        borrowed_reserved_slot: bool,
        effective_ready_at: f64,
    ) -> (i64, CancellationToken) {
        let fence = self.next_fence;
        self.next_fence += 1;
        let clean_native = req.clean_native();
        let yield_token = CancellationToken::new();

        self.waiters.remove(&req.turn_id);
        if let Some(ref native) = clean_native {
            self.by_native.insert(
                (req.provider_scope.clone(), native.clone()),
                req.turn_id.clone(),
            );
        }
        self.by_session
            .insert(req.session_id.clone(), req.turn_id.clone());
        self.by_turn.insert(
            req.turn_id.clone(),
            ActiveLeaseEntry {
                turn_id: req.turn_id,
                fence,
                space_id: req.space_id,
                session_id: req.session_id,
                provider_scope: req.provider_scope,
                native_id: clean_native,
                agent_id: req.agent_id,
                task_key: req.task_key,
                class: req.class,
                safe_to_yield: req.safe_to_yield,
                borrowed_reserved_slot,
                first_ready_at: effective_ready_at,
                state: LeaseState::Reserved,
                yield_token: yield_token.clone(),
            },
        );
        (fence, yield_token)
    }

    fn apply_yield_action(&mut self) -> (Option<String>, Option<String>) {
        let spec = self.limits.as_spec();
        let active = self.active_views();
        let waiting = self.waiting_vec();
        match evaluate_yield_action(&spec, &active, &waiting) {
            YieldAction::RequestYield {
                borrower_turn_id, ..
            } => {
                if let Some(entry) = self.by_turn.get_mut(&borrower_turn_id) {
                    entry.state = LeaseState::Yielding;
                    entry.yield_token.cancel();
                    return (Some(borrower_turn_id), None);
                }
                (None, None)
            }
            YieldAction::PromoteBorrowerToNormal { borrower_turn_id } => {
                if let Some(entry) = self.by_turn.get_mut(&borrower_turn_id) {
                    entry.borrowed_reserved_slot = false;
                    if entry.state == LeaseState::Yielding {
                        // A normal slot freed before yield took effect -> cancel pending yield!
                        entry.state = LeaseState::Active;
                        entry.yield_token = CancellationToken::new();
                    }
                    return (None, Some(borrower_turn_id));
                }
                (None, None)
            }
            YieldAction::None => (None, None),
        }
    }

    fn upsert_waiter(&mut self, req: &ReserveParams) -> CapacityCandidate {
        let preserved_ready_at = self
            .waiters
            .get(&req.turn_id)
            .map(|prev| prev.first_ready_at.min(req.first_ready_at))
            .unwrap_or(req.first_ready_at);
        let cand = req.to_candidate(preserved_ready_at);
        self.waiters.insert(req.turn_id.clone(), cand.clone());
        cand
    }

    fn remove_active(&mut self, turn_id: &str, fence: i64) -> Option<ActiveLeaseEntry> {
        let matches = self
            .by_turn
            .get(turn_id)
            .map(|e| e.fence == fence)
            .unwrap_or(false);
        if !matches {
            return None;
        }
        let entry = self.by_turn.remove(turn_id)?;
        if self.by_session.get(&entry.session_id).map(String::as_str) == Some(turn_id) {
            self.by_session.remove(&entry.session_id);
        }
        if let Some(ref native) = entry.native_id {
            let key = (entry.provider_scope.clone(), native.clone());
            if self.by_native.get(&key).map(String::as_str) == Some(turn_id) {
                self.by_native.remove(&key);
            }
        }
        Some(entry)
    }

    fn admissible_waiter_ids(&self) -> Vec<String> {
        let spec = self.limits.as_spec();
        let active = self.active_views();
        let mut remaining = self.waiting_vec();
        let mut out = Vec::new();
        // Simulate greedy admission order purely to return ordered wake candidates without mutating leases.
        let mut sim_active = active;
        while let Some((idx, borrowed)) = select_next_admissible(&spec, &sim_active, &remaining) {
            let chosen = remaining.remove(idx);
            out.push(chosen.turn_id.clone());
            sim_active.push(ActiveSlotView {
                turn_id: chosen.turn_id,
                space_id: chosen.space_id,
                session_id: chosen.session_id,
                native_key: chosen.native_key,
                agent_id: chosen.agent_id,
                task_key: chosen.task_key,
                is_direct_reply: chosen.is_direct_reply,
                safe_to_yield: chosen.safe_to_yield,
                borrowed_reserved_slot: borrowed,
                is_yielding: false,
                is_checking: false,
            });
        }
        out
    }
}

/// Lock-short, purely in-memory exclusivity and two-tier capacity coordinator (D87 / 3.1 / P0-B).
/// Never performs SQLite or network I/O while holding its mutex.
pub struct SessionCoordinator {
    inner: Mutex<InnerState>,
}

impl SessionCoordinator {
    pub fn new(limits: CapacityLimits) -> Self {
        Self {
            inner: Mutex::new(InnerState {
                limits,
                next_fence: 1,
                by_turn: BTreeMap::new(),
                by_session: BTreeMap::new(),
                by_native: BTreeMap::new(),
                waiters: BTreeMap::new(),
            }),
        }
    }

    /// Update runtime limits immediately (in-flight turns finish safely; raised limits return newly
    /// admissible waiter `turn_id`s in priority order for immediate wakeup).
    pub fn update_limits(&self, limits: CapacityLimits) -> Vec<String> {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        st.limits = limits;
        let _ = st.apply_yield_action();
        st.admissible_waiter_ids()
    }

    pub fn limits(&self) -> CapacityLimits {
        self.inner.lock().expect("coordinator lock poisoned").limits.clone()
    }

    /// Register or update a waiting candidate without reserving immediately (useful for batch tests
    /// and explicit queue visibility).
    pub fn register_waiter(&self, req: &ReserveParams) {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        st.upsert_waiter(req);
        let _ = st.apply_yield_action();
    }

    /// Remove a queued waiter (e.g. when cancelled or paused before admission).
    pub fn cancel_waiter(&self, turn_id: &str) -> bool {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        st.waiters.remove(turn_id).is_some()
    }

    /// Atomically check exclusivity (`turn_id`, `session_id`, `(provider_scope, native_id)`),
    /// two-tier limits (global + per-agent distinct `(space_id, task_key)` + DirectReply reserve
    /// + `safe_to_yield` borrow + P1-2 anti-starvation guard) via `execution::capacity`.
    pub fn try_reserve(&self, req: ReserveParams) -> ReserveOutcome {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");

        // 1. Deduplicate by turn_id first
        if let Some(existing) = st.by_turn.get(&req.turn_id) {
            return match existing.state {
                LeaseState::Checking => ReserveOutcome::Checking {
                    turn_id: existing.turn_id.clone(),
                },
                _ => ReserveOutcome::AlreadyActive {
                    fence: existing.fence,
                    borrowed_reserved_slot: existing.borrowed_reserved_slot,
                    yield_token: existing.yield_token.clone(),
                },
            };
        }

        let effective_ready_at = st
            .waiters
            .get(&req.turn_id)
            .map(|prev| prev.first_ready_at.min(req.first_ready_at))
            .unwrap_or(req.first_ready_at);
        let candidate = req.to_candidate(effective_ready_at);
        let spec = st.limits.as_spec();
        let active = st.active_views();
        let waiting = st.waiting_vec();

        match evaluate_candidate_admission(&spec, &active, &waiting, &candidate) {
            AdmissionVerdict::Admit {
                borrowed_reserved_slot,
            } => {
                let (fence, yield_token) =
                    st.grant_entry(req, borrowed_reserved_slot, effective_ready_at);
                ReserveOutcome::Reserved {
                    fence,
                    borrowed_reserved_slot,
                    yield_token,
                }
            }
            AdmissionVerdict::Checking { holder_turn_id } => ReserveOutcome::Checking {
                turn_id: holder_turn_id,
            },
            AdmissionVerdict::Wait(reason) => {
                st.upsert_waiter(&req);
                let (yield_requested_turn_id, _) = st.apply_yield_action();
                ReserveOutcome::Queued {
                    reason: reason.into(),
                    yield_requested_turn_id,
                }
            }
        }
    }

    /// Atomic single-critical-section handoff from an already-committed old turn to the next
    /// continuous turn segment (`N-P1-03`):
    /// 1. Verifies `(old_turn_id, old_fence)` and releases the old slot.
    /// 2. Promotes any borrower if a normal slot freed.
    /// 3. Re-runs `execution::capacity::select_next_admissible` against ALL waiting candidates
    ///    plus `next_req`.
    /// 4. If `next_req` wins, swaps directly into a new reservation inside the same lock (peak = 1!).
    /// 5. If another higher-priority waiter (DirectReply / earlier independent child) wins, keeps
    ///    `next_req` queued and returns the winner's `turn_id` to wake immediately!
    pub fn handoff_turn(
        &self,
        old_turn_id: &str,
        old_fence: i64,
        next_req: ReserveParams,
    ) -> CoordinatorHandoffOutcome {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");

        if st.remove_active(old_turn_id, old_fence).is_none() {
            return CoordinatorHandoffOutcome::OldFenceMismatch;
        }
        let _ = st.apply_yield_action();

        let next_cand = st.upsert_waiter(&next_req);
        let spec = st.limits.as_spec();
        let active = st.active_views();
        let waiting = st.waiting_vec();

        if let Some((idx, borrowed)) = select_next_admissible(&spec, &active, &waiting) {
            let winner = &waiting[idx];
            if winner.turn_id == next_req.turn_id {
                let effective_ready_at = next_cand.first_ready_at;
                let (fence, yield_token) = st.grant_entry(next_req, borrowed, effective_ready_at);
                return CoordinatorHandoffOutcome::GrantedNext {
                    fence,
                    borrowed_reserved_slot: borrowed,
                    yield_token,
                };
            }
            let winner_turn_id = winner.turn_id.clone();
            let wait_reason = match evaluate_candidate_admission(&spec, &active, &waiting, &next_cand) {
                AdmissionVerdict::Wait(r) => r.into(),
                _ => WaitReason::GlobalLimit,
            };
            return CoordinatorHandoffOutcome::YieldedToWaiter {
                winner_turn_id,
                wait_reason,
            };
        }

        let reason = match evaluate_candidate_admission(&spec, &active, &waiting, &next_cand) {
            AdmissionVerdict::Wait(r) => r.into(),
            _ => WaitReason::GlobalLimit,
        };
        CoordinatorHandoffOutcome::Queued { reason }
    }

    /// Bind an observed native session ID onto an active lease BEFORE sending prompt body.
    /// Rejects if another active lease already holds `(provider_scope, native_id)` (P0-8).
    pub fn bind_native_id_and_activate(
        &self,
        turn_id: &str,
        fence: i64,
        provider_scope: &str,
        native_id: Option<&str>,
    ) -> Result<(), &'static str> {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        let clean_native = native_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(ref native) = clean_native {
            if let Some(holder) = st
                .by_native
                .get(&(provider_scope.to_string(), native.clone()))
            {
                if holder != turn_id {
                    return Err("session.native_id_in_use");
                }
            }
        }

        let Some(entry) = st.by_turn.get_mut(turn_id) else {
            return Err("session.lease_not_found");
        };
        if entry.fence != fence {
            return Err("session.lease_fence_mismatch");
        }
        if entry.state != LeaseState::Yielding {
            entry.state = LeaseState::Active;
        }
        if let Some(native) = clean_native {
            entry.native_id = Some(native.clone());
            st.by_native
                .insert((provider_scope.to_string(), native), turn_id.to_string());
        }
        Ok(())
    }

    /// Transition an unexpectedly dropped lease to `Checking` while preserving its capacity hold
    /// until reconciliation confirms the underlying turn stopped (P0-9).
    pub fn mark_checking(&self, sig: &CheckingSignal) {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        if let Some(entry) = st.by_turn.get_mut(&sig.turn_id) {
            if entry.fence == sig.fence {
                entry.state = LeaseState::Checking;
            }
        }
    }

    /// Register a `Checking` hold recovered on Core startup for an unresolved `provider_turn` (D87).
    pub fn restore_checking_hold(
        &self,
        turn_id: String,
        fence: i64,
        space_id: String,
        session_id: String,
        agent_id: String,
        task_key: Option<String>,
    ) {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        if st.next_fence <= fence {
            st.next_fence = fence + 1;
        }
        st.by_session.insert(session_id.clone(), turn_id.clone());
        st.by_turn.insert(
            turn_id.clone(),
            ActiveLeaseEntry {
                turn_id,
                fence,
                space_id,
                session_id,
                provider_scope: String::new(),
                native_id: None,
                agent_id,
                task_key,
                class: TurnClass::BackgroundWork,
                safe_to_yield: false,
                borrowed_reserved_slot: false,
                first_ready_at: 0.0,
                state: LeaseState::Checking,
                yield_token: CancellationToken::new(),
            },
        );
    }

    /// Release a lease ONLY when `(turn_id, fence)` matches exactly (stale fence releases 0!),
    /// promote any `safe_to_yield` borrower if a normal slot freed up first, and identify the next
    /// admissible waiter in priority order.
    pub fn release_with_report(&self, turn_id: &str, fence: i64) -> ReleaseReport {
        let mut st = self.inner.lock().expect("coordinator lock poisoned");
        if st.remove_active(turn_id, fence).is_none() {
            return ReleaseReport::default();
        }
        let (_, promoted_borrower_turn_id) = st.apply_yield_action();
        let next_admissible_turn_id = st.admissible_waiter_ids().into_iter().next();
        ReleaseReport {
            released: true,
            promoted_borrower_turn_id,
            next_admissible_turn_id,
        }
    }

    /// Release a lease ONLY when `(turn_id, fence)` matches exactly (stale fence releases 0!).
    pub fn release(&self, turn_id: &str, fence: i64) -> bool {
        self.release_with_report(turn_id, fence).released
    }

    /// True when any active (`reserved / active / yielding / checking`) lease holds `session_id`.
    pub fn has_active_session(&self, session_id: &str) -> bool {
        self.inner
            .lock()
            .expect("coordinator lock poisoned")
            .by_session
            .contains_key(session_id)
    }

    /// Read-only activity snapshot for `ProviderActivityHub` (T-P1-05).
    pub fn activity_snapshot(&self) -> Vec<ProviderActivityEntry> {
        let st = self.inner.lock().expect("coordinator lock poisoned");
        st.by_turn
            .values()
            .map(|e| ProviderActivityEntry {
                turn_id: e.turn_id.clone(),
                fence: e.fence,
                space_id: e.space_id.clone(),
                agent_id: e.agent_id.clone(),
                session_id: e.session_id.clone(),
                state: e.state,
            })
            .collect()
    }

    pub fn active_count(&self) -> usize {
        self.inner.lock().expect("coordinator lock poisoned").by_turn.len()
    }

    pub fn waiter_count(&self) -> usize {
        self.inner.lock().expect("coordinator lock poisoned").waiters.len()
    }

    pub fn lease_state(&self, turn_id: &str) -> Option<LeaseState> {
        self.inner
            .lock()
            .expect("coordinator lock poisoned")
            .by_turn
            .get(turn_id)
            .map(|e| e.state)
    }

    pub fn is_borrowed_reserved(&self, turn_id: &str) -> Option<bool> {
        self.inner
            .lock()
            .expect("coordinator lock poisoned")
            .by_turn
            .get(turn_id)
            .map(|e| e.borrowed_reserved_slot)
    }
}
