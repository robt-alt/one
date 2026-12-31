//! Pure, business-agnostic two-tier concurrency, DirectReply reservation/preemption,
//! `unblocks` prioritization, and anti-starvation scheduling math (3.1 / D75 / D76 / N-P1-03 / P1-2).
//!
//! Strictly ZERO imports from `work/`, `sessions/`, `application/`, `plugins/`, `workflows/`, or `triggers/`.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Structured capacity admission wait reason returned when a candidate cannot enter immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacityWaitReason {
    SessionBusy,
    MemberLimit,
    GlobalLimit,
}

impl CapacityWaitReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SessionBusy => "session_busy",
            Self::MemberLimit => "member_limit",
            Self::GlobalLimit => "global_limit",
        }
    }
}

/// Pure two-tier capacity policy snapshot passed into admission & scheduling calculations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacityLimitsSpec {
    pub global_max: usize,
    pub default_per_agent_max: usize,
    pub direct_reply_reservation: usize,
    pub agent_overrides: BTreeMap<String, usize>,
}

impl Default for CapacityLimitsSpec {
    fn default() -> Self {
        Self {
            global_max: 10,
            default_per_agent_max: 3,
            direct_reply_reservation: 1,
            agent_overrides: BTreeMap::new(),
        }
    }
}

impl CapacityLimitsSpec {
    pub fn effective_global_max(&self) -> usize {
        self.global_max.max(1)
    }

    pub fn limit_for_agent(&self, agent_id: &str) -> usize {
        self.agent_overrides
            .get(agent_id)
            .copied()
            .unwrap_or(self.default_per_agent_max)
            .max(1)
    }

    /// Background soft cap when `global_max > 1` and `direct_reply_reservation > 0`.
    /// When `global_max == 1`, returns `1` so background work can run when no DirectReply is waiting (3.1 rule 4).
    pub fn background_normal_cap(&self) -> usize {
        let g = self.effective_global_max();
        if g > 1 && self.direct_reply_reservation > 0 {
            g.saturating_sub(self.direct_reply_reservation).max(1)
        } else {
            g
        }
    }
}

/// Read-only view of one currently held capacity slot (`reserved / active / yielding / checking`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSlotView {
    pub turn_id: String,
    pub space_id: String,
    pub session_id: String,
    pub native_key: Option<(String, String)>,
    pub agent_id: String,
    pub task_key: Option<String>,
    pub is_direct_reply: bool,
    pub safe_to_yield: bool,
    pub borrowed_reserved_slot: bool,
    pub is_yielding: bool,
    pub is_checking: bool,
}

/// Domain-computed fact proving that executing a candidate will produce a missing output
/// currently blocking another downstream task/run (N-P1-03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnblockFact {
    /// Stable identifier of the blocked downstream object (e.g. `work/wo_child_1` or `run/r2`).
    pub blocked_target_id: String,
    /// Specific missing output name/key awaited by the blocked object.
    pub missing_output: String,
    /// Binding/plan revision under which this dependency was verified.
    pub binding_revision: i64,
}

/// Pure read-only description of a ready candidate competing for model-turn capacity.
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityCandidate {
    pub turn_id: String,
    pub space_id: String,
    pub session_id: String,
    pub native_key: Option<(String, String)>,
    pub agent_id: String,
    pub task_key: Option<String>,
    pub is_direct_reply: bool,
    pub safe_to_yield: bool,
    pub first_ready_at: f64,
    pub unblocks: Vec<UnblockFact>,
}

impl CapacityCandidate {
    /// True when this candidate directly unblocks `target_task_key`.
    pub fn unblocks_target(&self, target_task_key: &str) -> bool {
        self.unblocks
            .iter()
            .any(|fact| fact.blocked_target_id == target_task_key)
    }
}

/// Admission verdict for a single candidate under current active occupancy and waiting queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionVerdict {
    Admit { borrowed_reserved_slot: bool },
    Checking { holder_turn_id: String },
    Wait(CapacityWaitReason),
}

/// Preemption / promotion decision for the DirectReply reserved slot (3.1 rule 4–5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YieldAction {
    /// A DirectReply is waiting and all slots are occupied; ask a `safe_to_yield` borrower to yield.
    RequestYield {
        borrower_turn_id: String,
        waiting_direct_reply_turn_id: String,
    },
    /// A normal slot opened before the borrower finished yielding; promote borrower to a normal slot
    /// and cancel the pending yield request.
    PromoteBorrowerToNormal { borrower_turn_id: String },
    /// No yield or promotion change needed.
    None,
}

/// Deterministic priority comparator for two candidates (3.1 rules 3, 6 & N-P1-03):
/// 1. `DirectReply` strictly ahead of background work
/// 2. Background work that directly `unblocks` a blocked dependent ahead of ordinary background work
/// 3. Earlier `first_ready_at` first
/// 4. Lexicographically smaller `turn_id` as stable tie-breaker
pub fn compare_candidate_priority(a: &CapacityCandidate, b: &CapacityCandidate) -> Ordering {
    b.is_direct_reply
        .cmp(&a.is_direct_reply)
        .then_with(|| (!b.unblocks.is_empty()).cmp(&(!a.unblocks.is_empty())))
        .then_with(|| a.first_ready_at.total_cmp(&b.first_ready_at))
        .then_with(|| a.turn_id.cmp(&b.turn_id))
}

/// Evaluate whether `candidate` may be admitted right now under hard limits, exclusivity,
/// `DirectReply` reservation / `safe_to_yield` borrowing, and P1-2 parent/child anti-starvation.
pub fn evaluate_candidate_admission(
    limits: &CapacityLimitsSpec,
    active: &[ActiveSlotView],
    waiting: &[CapacityCandidate],
    candidate: &CapacityCandidate,
) -> AdmissionVerdict {
    // 1. Exclusive One session check
    if let Some(holder) = active.iter().find(|s| s.session_id == candidate.session_id) {
        if holder.is_checking {
            return AdmissionVerdict::Checking {
                holder_turn_id: holder.turn_id.clone(),
            };
        }
        return AdmissionVerdict::Wait(CapacityWaitReason::SessionBusy);
    }

    // 2. Exclusive provider native session check
    if let Some(ref native_key) = candidate.native_key {
        if let Some(holder) = active
            .iter()
            .find(|s| s.native_key.as_ref() == Some(native_key))
        {
            if holder.is_checking {
                return AdmissionVerdict::Checking {
                    holder_turn_id: holder.turn_id.clone(),
                };
            }
            return AdmissionVerdict::Wait(CapacityWaitReason::SessionBusy);
        }
    }

    // 3. Per-agent distinct `(space_id, task_key)` limit (skipped when `task_key` is None)
    if let Some(ref task_key) = candidate.task_key {
        let mut active_tasks: BTreeSet<(&str, &str)> = BTreeSet::new();
        for slot in active {
            if slot.agent_id == candidate.agent_id {
                if let Some(ref tk) = slot.task_key {
                    active_tasks.insert((slot.space_id.as_str(), tk.as_str()));
                }
            }
        }
        let agent_cap = limits.limit_for_agent(&candidate.agent_id);
        let already_counted =
            active_tasks.contains(&(candidate.space_id.as_str(), task_key.as_str()));

        if !already_counted && active_tasks.len() >= agent_cap {
            return AdmissionVerdict::Wait(CapacityWaitReason::MemberLimit);
        }

        // P1-2 Anti-Starvation Guard (3.1 table):
        // When the member is already at `agent_cap` and `candidate` would piggyback via
        // `already_counted` (e.g. parent P inserting another turn while independent child C is
        // already ready and waiting for the same agent), pause P unless P directly `unblocks` C!
        if already_counted && active_tasks.len() >= agent_cap {
            let starved_earlier_other_task = waiting.iter().any(|other| {
                other.turn_id != candidate.turn_id
                    && other.agent_id == candidate.agent_id
                    && other.task_key.as_deref().is_some_and(|other_tk| {
                        (other.space_id.as_str(), other_tk)
                            != (candidate.space_id.as_str(), task_key.as_str())
                            && !active_tasks.contains(&(other.space_id.as_str(), other_tk))
                            && !candidate.unblocks_target(other_tk)
                            && (other.first_ready_at < candidate.first_ready_at
                                || (other.first_ready_at == candidate.first_ready_at
                                    && other.turn_id < candidate.turn_id))
                    })
            });
            if starved_earlier_other_task {
                return AdmissionVerdict::Wait(CapacityWaitReason::MemberLimit);
            }
        }
    }

    // 4. Global concurrency cap + DirectReply reservation & `safe_to_yield` borrow (3.1 rules 3–5)
    let global_max = limits.effective_global_max();
    let active_total = active.len();
    if active_total >= global_max {
        return AdmissionVerdict::Wait(CapacityWaitReason::GlobalLimit);
    }

    let other_direct_reply_waiting = waiting
        .iter()
        .any(|w| w.is_direct_reply && w.turn_id != candidate.turn_id);

    if !candidate.is_direct_reply && global_max > 1 && limits.direct_reply_reservation > 0 {
        let bg_normal_cap = limits.background_normal_cap();
        if active_total >= bg_normal_cap {
            // Reserved slot(s) may ONLY be borrowed when NO DirectReply is waiting AND `safe_to_yield` is true.
            if other_direct_reply_waiting || !candidate.safe_to_yield {
                return AdmissionVerdict::Wait(CapacityWaitReason::GlobalLimit);
            }
            return AdmissionVerdict::Admit {
                borrowed_reserved_slot: true,
            };
        }
    } else if !candidate.is_direct_reply && global_max == 1 && other_direct_reply_waiting {
        // When global_max == 1 and a DirectReply is concurrently waiting, DirectReply always wins first.
        return AdmissionVerdict::Wait(CapacityWaitReason::GlobalLimit);
    }

    AdmissionVerdict::Admit {
        borrowed_reserved_slot: false,
    }
}

/// Select the highest-priority admissible candidate from `waiting` (3.1 rules 2, 6).
/// Skips candidates blocked by `member_limit` or `session_busy` so other eligible candidates
/// (such as the same member's DirectReply or another member's task) still make forward progress.
pub fn select_next_admissible(
    limits: &CapacityLimitsSpec,
    active: &[ActiveSlotView],
    waiting: &[CapacityCandidate],
) -> Option<(usize, bool)> {
    if waiting.is_empty() {
        return None;
    }
    let mut order: Vec<usize> = (0..waiting.len()).collect();
    order.sort_by(|&i, &j| compare_candidate_priority(&waiting[i], &waiting[j]));

    for idx in order {
        if let AdmissionVerdict::Admit {
            borrowed_reserved_slot,
        } = evaluate_candidate_admission(limits, active, waiting, &waiting[idx])
        {
            return Some((idx, borrowed_reserved_slot));
        }
    }
    None
}

/// Compute whether a `safe_to_yield` borrower should be asked to yield for a waiting `DirectReply`,
/// OR whether a normal slot opened first so a borrower should be promoted back to normal (3.1 rule 5).
pub fn evaluate_yield_action(
    limits: &CapacityLimitsSpec,
    active: &[ActiveSlotView],
    waiting: &[CapacityCandidate],
) -> YieldAction {
    let global_max = limits.effective_global_max();
    if global_max <= 1 || limits.direct_reply_reservation == 0 {
        return YieldAction::None;
    }

    let bg_normal_cap = limits.background_normal_cap();

    // 1. If total active occupancy dropped to or below `bg_normal_cap` (a normal slot opened first!),
    //    promote any existing borrower back to normal and cancel any pending yield!
    if active.len() <= bg_normal_cap {
        if let Some(borrower) = active
            .iter()
            .filter(|s| s.borrowed_reserved_slot && !s.is_checking)
            .min_by(|a, b| a.turn_id.cmp(&b.turn_id))
        {
            return YieldAction::PromoteBorrowerToNormal {
                borrower_turn_id: borrower.turn_id.clone(),
            };
        }
    }

    // 2. If a DirectReply is waiting AND global slots are full, trigger yield on a `safe_to_yield`
    //    borrower that has not already transitioned to `yielding` or `checking`.
    if active.len() >= global_max {
        if let Some(direct_waiter) = waiting
            .iter()
            .filter(|w| w.is_direct_reply)
            .min_by(|a, b| compare_candidate_priority(a, b))
        {
            if let Some(borrower) = active
                .iter()
                .filter(|s| {
                    s.borrowed_reserved_slot && s.safe_to_yield && !s.is_yielding && !s.is_checking
                })
                .min_by(|a, b| a.turn_id.cmp(&b.turn_id))
            {
                return YieldAction::RequestYield {
                    borrower_turn_id: borrower.turn_id.clone(),
                    waiting_direct_reply_turn_id: direct_waiter.turn_id.clone(),
                };
            }
        }
    }

    YieldAction::None
}

#[cfg(test)]
#[path = "capacity_tests.rs"]
mod tests;
