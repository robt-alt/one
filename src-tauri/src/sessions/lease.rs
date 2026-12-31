use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::execution::capacity::{CapacityWaitReason, UnblockFact};
use crate::execution::ports::AttemptKey;
use crate::execution::wire::{GrantSnapshot, Mode, ProcessIdentity, ProviderEnvironment};

/// Classification of a turn for real-time chat reservation vs background work scheduling (3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnClass {
    DirectReply,
    BackgroundWork,
}

/// Desired session lifecycle mode selected by `SessionManager::acquire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionMode {
    Fresh,
    Resume(String),
    Fork(String),
}

impl SessionMode {
    pub fn wire_mode(&self) -> Mode {
        match self {
            Self::Fresh => Mode::Fresh,
            Self::Resume(_) => Mode::Resume,
            Self::Fork(_) => Mode::Fork,
        }
    }
}

/// Caller intent passed to `SessionManager::acquire`.
#[derive(Debug, Clone)]
pub struct TurnIntent {
    pub turn_id: String,
    pub request_id: String,
    pub space_id: String,
    pub owner_kind: String,
    pub owner_id: String,
    pub agent_id: String,
    pub task_key: Option<String>,
    pub attempt: Option<AttemptKey>,
    pub responsibility: String,
    pub subject_key: String,
    pub grant: GrantSnapshot,
    pub environment: ProviderEnvironment,
    pub class: TurnClass,
    pub safe_to_yield: bool,
    pub preferred_mode: Option<SessionMode>,
    /// Original ready timestamp preserved across yield/requeue cycles (3.1 rule 6).
    pub first_ready_at: Option<f64>,
    /// Domain-computed downstream unblock facts passed into `execution::capacity` (N-P1-03).
    pub unblocks: Vec<UnblockFact>,
}

/// Non-blocking signal emitted by `SessionLease::drop` when a lease exits without explicit `finish`
/// (P0-9: never block on SQLite or release capacity directly inside `Drop`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckingSignal {
    pub turn_id: String,
    pub session_id: String,
    pub fence: i64,
    pub space_id: String,
    pub owner_instance: String,
}

/// Exclusive in-memory + DB-backed RAII lease guard for one active model turn (3.1 / P0-9).
#[derive(Debug)]
pub struct SessionLease {
    pub session_id: String,
    pub ref_id: String,
    pub ref_rev: i64,
    pub turn_id: String,
    pub fence: i64,
    pub slot_key: String,
    pub mode: SessionMode,
    pub space_id: String,
    pub owner_instance: String,
    pub provider_scope: String,
    pub operation_revision: i64,
    /// True when this lease borrowed a DirectReply reserved slot (`safe_to_yield = true`).
    pub borrowed_reserved_slot: bool,
    /// Cancellation token fired immediately if a DirectReply preempts this `safe_to_yield` borrower.
    pub yield_token: CancellationToken,
    finished: bool,
    checking_tx: mpsc::UnboundedSender<CheckingSignal>,
}

impl SessionLease {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        session_id: String,
        ref_id: String,
        ref_rev: i64,
        turn_id: String,
        fence: i64,
        slot_key: String,
        mode: SessionMode,
        space_id: String,
        owner_instance: String,
        provider_scope: String,
        operation_revision: i64,
        borrowed_reserved_slot: bool,
        yield_token: CancellationToken,
        checking_tx: mpsc::UnboundedSender<CheckingSignal>,
    ) -> Self {
        Self {
            session_id,
            ref_id,
            ref_rev,
            turn_id,
            fence,
            slot_key,
            mode,
            space_id,
            owner_instance,
            provider_scope,
            operation_revision,
            borrowed_reserved_slot,
            yield_token,
            finished: false,
            checking_tx,
        }
    }

    pub(crate) fn mark_finished(&mut self) {
        self.finished = true;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if !self.finished {
            // P0-9: synchronously deliver checking signal without blocking or freeing capacity!
            let _ = self.checking_tx.send(CheckingSignal {
                turn_id: self.turn_id.clone(),
                session_id: self.session_id.clone(),
                fence: self.fence,
                space_id: self.space_id.clone(),
                owner_instance: self.owner_instance.clone(),
            });
        }
    }
}

/// Handshake evidence reported by an adapter BEFORE sending business prompt body (P0-8).
#[derive(Debug, Clone)]
pub struct OpenedSession {
    pub observed_mode: Mode,
    pub provider_scope: String,
    pub native_id: Option<String>,
    pub source_native_id: Option<String>,
    pub handshake_ref: String,
    pub process: Option<ProcessIdentity>,
    pub remote_job_id: Option<String>,
}

/// One-shot send authorization token issued only after strict handshake & DB `pending -> sent` commit.
#[derive(Debug)]
pub struct SendPermit {
    pub turn_id: String,
    pub session_id: String,
    pub fence: i64,
    pub native_id: Option<String>,
    pub operation_revision: i64,
    consumed: bool,
}

impl SendPermit {
    pub(crate) fn new(
        turn_id: String,
        session_id: String,
        fence: i64,
        native_id: Option<String>,
        operation_revision: i64,
    ) -> Self {
        Self {
            turn_id,
            session_id,
            fence,
            native_id,
            operation_revision,
            consumed: false,
        }
    }

    /// Consume the permit exactly once right before writing the prompt payload.
    pub fn consume(&mut self) -> bool {
        if self.consumed {
            false
        } else {
            self.consumed = true;
            true
        }
    }
}

/// Structured evidence passed to `SessionManager::finish` after a turn terminates cleanly or fails.
#[derive(Debug, Clone)]
pub struct TurnEnd {
    pub confirmed_stopped: bool,
    pub status: String, // "done" | "void" | "unknown"
    pub native_turn_id: Option<String>,
    pub end_evidence_ref: Option<String>,
    pub result_ref: Option<String>,
    pub extend_expiry_secs: Option<f64>,
}

/// Reason a turn could not be immediately admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitReason {
    SessionBusy,
    MemberLimit,
    GlobalLimit,
}

impl WaitReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SessionBusy => "session_busy",
            Self::MemberLimit => "member_limit",
            Self::GlobalLimit => "global_limit",
        }
    }
}

impl From<CapacityWaitReason> for WaitReason {
    fn from(value: CapacityWaitReason) -> Self {
        match value {
            CapacityWaitReason::SessionBusy => Self::SessionBusy,
            CapacityWaitReason::MemberLimit => Self::MemberLimit,
            CapacityWaitReason::GlobalLimit => Self::GlobalLimit,
        }
    }
}

/// Outcome of an atomic `SessionManager::handoff_turn` call (N-P1-03).
#[derive(Debug)]
pub enum HandoffResult {
    /// The next turn segment won capacity inside the same critical section (peak occupancy stayed 1).
    Continued(SessionLease),
    /// Another higher-priority waiter (e.g. DirectReply or earlier independent task) won the slot;
    /// the next segment stays queued and `woken_turn_id` identifies who should be woken next.
    Yielded {
        reason: WaitReason,
        woken_turn_id: Option<String>,
    },
    /// Old turn failed to confirm stopped (`unknown`), so capacity stays held in `checking`.
    Checking { old_turn_id: String },
}

/// Result of `SessionManager::acquire`.
#[derive(Debug)]
pub enum Admission {
    Granted(SessionLease),
    Queued(WaitReason),
    Reconcile(String),
}

/// Transactional update to an existing `one_session_refs` row.
#[derive(Debug, Clone)]
pub enum RefChange {
    Revoke { ref_id: String, now: f64 },
    SetExpiry { ref_id: String, expires_at: f64 },
    TouchUsed { ref_id: String, now: f64 },
}
