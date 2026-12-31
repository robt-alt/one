use std::collections::{BTreeMap, BTreeSet};

use crate::domain::work::decider::{
    decide_after_stage_complete, find_preceding_produce_stage_index,
    resolve_rework_produce_stage_index, StageAdvanceDecision,
};
use crate::domain::work::models::{WorkOrder, WorkStageKind};
use crate::domain::work::verdict_parser::{aggregate_review_verdicts, ParsedReviewVerdict};
use crate::execution::wire::{
    MaterialVersion, Materials, ReviewAction, ReviewDecision, ReviewRound, StageAdvance,
};

/// Engineering baseline cap for total automatic reopens per run (T-P1-08 / 01#reopen-budget).
pub const DEFAULT_MAX_TOTAL_REOPENS: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewSource {
    StageReview,
    ChatReview,
    ManualRework,
    OwnerTakeover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetScope {
    WholeStage,
    Units(BTreeSet<String>),
    Unspecified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewReport {
    pub source_ref: String,
    pub round_id: String,
    pub reviewer_id: String,
    pub reviewer_name: String,
    /// `"approved"` | `"changes_requested"` | `"blocked_upstream"` | `None` (uncertain)
    pub verdict: Option<String>,
    pub raw_scope: TargetScope,
    /// Unfiltered raw unit IDs supplied by the reviewer (preserved for validation & audit).
    pub raw_target_ids: Vec<String>,
    pub blocker_role: String,
    pub summary: String,
    /// Material versions actually read by the reviewer when producing this report.
    pub materials: Materials,
    pub replaces_source_ref: Option<String>,
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReviewInput<'a> {
    pub order: &'a WorkOrder,
    pub round: &'a ReviewRound,
    pub reports: &'a [ReviewReport],
    pub source: ReviewSource,
    pub handoff_available: bool,
    pub consumed_decisions: &'a BTreeSet<String>,
    pub auto_reopens_used: u32,
    pub max_total_reopens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewError {
    pub code: String,
    pub detail: String,
}

/// Deterministic parallel review round key (01#round-key / T-P0-04).
/// Encodes `[1, space_id, order_id, run_id, stage_id, action_id, material_set_id, sorted_reviewers]`
/// as canonical compact JSON so parallel nodes, chat reviews, and approval cards share one round.
pub fn encode_review_round_id(
    space_id: &str,
    order_id: &str,
    run_id: Option<&str>,
    stage_id: &str,
    action_id: &str,
    material_set_id: &str,
    required_reviewers: &BTreeSet<String>,
) -> String {
    let sorted_reviewers: Vec<&str> = required_reviewers.iter().map(String::as_str).collect();
    serde_json::json!([
        1,
        space_id,
        order_id,
        run_id,
        stage_id,
        action_id,
        material_set_id,
        sorted_reviewers,
    ])
    .to_string()
}

/// Deterministic review decision key shared across automatic, chat, and manual paths.
pub fn encode_decision_key(
    space_id: &str,
    order_id: &str,
    round_id: &str,
    materials: &Materials,
    phase: &str,
) -> String {
    let mat_sig: Vec<(&str, &str, &str)> = materials
        .iter()
        .map(|(k, v)| (k.as_str(), v.resource_id.as_str(), v.version.as_str()))
        .collect();
    serde_json::json!([1, space_id, order_id, round_id, mat_sig, phase]).to_string()
}

/// Pure, deterministic 1.1 review decision engine (`01#review`).
/// Never reads SQLite or executes I/O; operates strictly on in-memory `ReviewInput`.
pub fn decide_review(input: ReviewInput<'_>) -> Result<ReviewDecision, ReviewError> {
    let order = input.order;
    let round = input.round;

    let stage_idx = order
        .stages
        .iter()
        .position(|s| s.id == round.stage_id)
        .ok_or_else(|| ReviewError {
            code: "review.stage_not_found".to_string(),
            detail: format!("Review stage '{}' not found on order '{}'", round.stage_id, order.id),
        })?;

    // 1. Identify valid reports for this round & material snapshot; relegate stale reports to history_only.
    let mut history_only = Vec::new();
    let mut by_reviewer: BTreeMap<String, Vec<&ReviewReport>> = BTreeMap::new();

    for report in input.reports {
        if report.round_id != round.id {
            history_only.push(report.source_ref.clone());
            continue;
        }
        if !round.required_reviewers.is_empty()
            && !round.required_reviewers.contains(&report.reviewer_id)
            && !matches!(input.source, ReviewSource::ManualRework | ReviewSource::OwnerTakeover)
        {
            history_only.push(report.source_ref.clone());
            continue;
        }
        if !materials_match_round(&report.materials, &round.materials) {
            history_only.push(report.source_ref.clone());
            continue;
        }
        by_reviewer
            .entry(report.reviewer_id.clone())
            .or_default()
            .push(report);
    }

    if by_reviewer.is_empty() {
        let phase = if history_only.is_empty() {
            "collect"
        } else {
            "history_only"
        };
        let decision_key = encode_decision_key(
            &order.space_id,
            &order.id,
            &round.id,
            &round.materials,
            phase,
        );
        return Ok(ReviewDecision {
            decision_key,
            action: if history_only.is_empty() {
                ReviewAction::Collect
            } else {
                ReviewAction::HistoryOnly
            },
            rework_units: BTreeSet::new(),
            reopen_reviews: BTreeSet::new(),
            keep: round.materials.clone(),
            charge_rework: false,
            history_only,
        });
    }

    // Deduplicate same-reviewer identical submissions and detect conflicting submissions without explicit replacement.
    let mut effective_reports: BTreeMap<String, &ReviewReport> = BTreeMap::new();
    for (reviewer_id, list) in &by_reviewer {
        let replaced_refs: BTreeSet<&str> = list
            .iter()
            .filter_map(|r| r.replaces_source_ref.as_deref())
            .collect();
        let active: Vec<&ReviewReport> = list
            .iter()
            .copied()
            .filter(|r| !replaced_refs.contains(r.source_ref.as_str()))
            .collect();

        if active.is_empty() {
            continue;
        }
        let first = active[0];
        let all_equivalent = active.iter().all(|r| {
            r.verdict == first.verdict
                && r.raw_scope == first.raw_scope
                && r.raw_target_ids == first.raw_target_ids
                && r.blocker_role == first.blocker_role
        });
        if !all_equivalent {
            let decision_key = encode_decision_key(
                &order.space_id,
                &order.id,
                &round.id,
                &round.materials,
                "require_decision",
            );
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::RequireDecision {
                    reason: format!("conflicting_reports_from_reviewer:{reviewer_id}"),
                },
                rework_units: BTreeSet::new(),
                reopen_reviews: BTreeSet::new(),
                keep: round.materials.clone(),
                charge_rework: false,
                history_only,
            });
        }
        effective_reports.insert(reviewer_id.clone(), first);
    }

    // Check if any required reviewers have not submitted yet.
    let missing_required = round
        .required_reviewers
        .iter()
        .any(|req| !effective_reports.contains_key(req));
    if missing_required
        && !matches!(input.source, ReviewSource::ManualRework | ReviewSource::OwnerTakeover)
    {
        let decision_key = encode_decision_key(
            &order.space_id,
            &order.id,
            &round.id,
            &round.materials,
            "collect",
        );
        return Ok(ReviewDecision {
            decision_key,
            action: ReviewAction::Collect,
            rework_units: BTreeSet::new(),
            reopen_reviews: BTreeSet::new(),
            keep: round.materials.clone(),
            charge_rework: false,
            history_only,
        });
    }

    // 2. Determine target produce stage & validate targets strictly (never silently fall back to whole stage on invalid targets).
    let valid_round_units: BTreeSet<String> = round.materials.keys().cloned().collect();
    let produce_stage_idx = match input.source {
        ReviewSource::ManualRework => {
            let explicit_ids: Vec<String> = effective_reports
                .values()
                .flat_map(|r| r.raw_target_ids.iter().cloned())
                .collect();
            resolve_rework_produce_stage_index(&order.stages, stage_idx as i32, &explicit_ids)
        }
        _ => find_preceding_produce_stage_index(&order.stages, stage_idx),
    };
    let stage_unit_ids: BTreeSet<String> = produce_stage_idx
        .and_then(|idx| order.stages.get(idx))
        .filter(|s| s.stage_kind == WorkStageKind::Produce)
        .map(|s| s.units.iter().map(|u| u.id.clone()).collect())
        .unwrap_or_default();

    // 3. Aggregate verdicts in deterministic reviewer_id order (BlockedUpstream > ChangesRequested > Uncertain > Approved).
    let mut per_reviewer: Vec<(String, ParsedReviewVerdict)> = Vec::new();
    let mut target_scope_error: Option<String> = None;
    let mut resolved_rework_targets: BTreeSet<String> = BTreeSet::new();

    for (reviewer_id, report) in &effective_reports {
        if report.verdict.as_deref() == Some("changes_requested") {
            match &report.raw_scope {
                TargetScope::WholeStage => {
                    for uid in &valid_round_units {
                        if stage_unit_ids.is_empty() || stage_unit_ids.contains(uid) {
                            resolved_rework_targets.insert(uid.clone());
                        }
                    }
                    if resolved_rework_targets.is_empty() {
                        target_scope_error = Some("empty_whole_stage_targets".to_string());
                    }
                }
                TargetScope::Units(explicit) => {
                    if explicit.is_empty() {
                        target_scope_error = Some("empty_explicit_targets".to_string());
                    } else {
                        let invalid: Vec<&String> = explicit
                            .iter()
                            .filter(|uid| {
                                !valid_round_units.contains(*uid)
                                    || (!stage_unit_ids.is_empty() && !stage_unit_ids.contains(*uid))
                            })
                            .collect();
                        if !invalid.is_empty() {
                            target_scope_error = Some(format!(
                                "invalid_or_out_of_stage_targets:{}",
                                invalid
                                    .iter()
                                    .map(|s| s.as_str())
                                    .collect::<Vec<_>>()
                                    .join(",")
                            ));
                        } else {
                            resolved_rework_targets.extend(explicit.iter().cloned());
                        }
                    }
                }
                TargetScope::Unspecified => {
                    target_scope_error = Some("unspecified_rework_targets".to_string());
                }
            }
        }

        per_reviewer.push((
            reviewer_id.clone(),
            ParsedReviewVerdict {
                verdict: report.verdict.clone(),
                target_unit_ids: resolved_rework_targets.iter().cloned().collect(),
                raw_target_ids: report.raw_target_ids.clone(),
                blocker_role: report.blocker_role.clone(),
                summary: report.summary.clone(),
            },
        ));
    }

    let aggregated = aggregate_review_verdicts(&per_reviewer);

    // 4. Priority 1: BlockedUpstream always wins (even if another reviewer had invalid target scope; does NOT charge rework).
    if aggregated.verdict.as_deref() == Some("blocked_upstream") {
        // Check automatic reopen budget (01#reopen-budget / T-P1-08)
        let cap = if input.max_total_reopens == 0 {
            DEFAULT_MAX_TOTAL_REOPENS
        } else {
            input.max_total_reopens
        };
        if input.auto_reopens_used >= cap {
            let decision_key = encode_decision_key(
                &order.space_id,
                &order.id,
                &round.id,
                &round.materials,
                "reopen_budget_exhausted",
            );
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::RequireDecision {
                    reason: "max_total_reopens_reached".to_string(),
                },
                rework_units: BTreeSet::new(),
                reopen_reviews: BTreeSet::new(),
                keep: round.materials.clone(),
                charge_rework: false,
                history_only,
            });
        }
        let decision_key = encode_decision_key(
            &order.space_id,
            &order.id,
            &round.id,
            &round.materials,
            "blocked_upstream",
        );
        return Ok(ReviewDecision {
            decision_key,
            action: ReviewAction::BlockedUpstream {
                role: aggregated.blocker_role,
            },
            rework_units: BTreeSet::new(),
            reopen_reviews: BTreeSet::new(),
            keep: round.materials.clone(),
            charge_rework: false,
            history_only,
        });
    }

    // 5. Priority 2: ChangesRequested -> validate targets, produce stage, budgets, handoff.
    if aggregated.verdict.as_deref() == Some("changes_requested") {
        if let Some(reason) = target_scope_error {
            let decision_key = encode_decision_key(
                &order.space_id,
                &order.id,
                &round.id,
                &round.materials,
                "require_decision",
            );
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::RequireDecision { reason },
                rework_units: BTreeSet::new(),
                reopen_reviews: BTreeSet::new(),
                keep: round.materials.clone(),
                charge_rework: false,
                history_only,
            });
        }
        if produce_stage_idx.is_none() || resolved_rework_targets.is_empty() {
            let decision_key = encode_decision_key(
                &order.space_id,
                &order.id,
                &round.id,
                &round.materials,
                "require_decision",
            );
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::RequireDecision {
                    reason: "no_preceding_produce_stage".to_string(),
                },
                rework_units: BTreeSet::new(),
                reopen_reviews: BTreeSet::new(),
                keep: round.materials.clone(),
                charge_rework: false,
                history_only,
            });
        }

        // Check rework budget & automatic reopen cap (unless explicitly overridden by manual rework)
        let is_automatic = !matches!(input.source, ReviewSource::ManualRework);
        let cap = if input.max_total_reopens == 0 {
            DEFAULT_MAX_TOTAL_REOPENS
        } else {
            input.max_total_reopens
        };
        if is_automatic
            && (order.rework_count >= order.max_rework_rounds || input.auto_reopens_used >= cap)
        {
            let reason = if order.rework_count >= order.max_rework_rounds {
                "rework_budget_exhausted"
            } else {
                "max_total_reopens_reached"
            };
            let decision_key = encode_decision_key(
                &order.space_id,
                &order.id,
                &round.id,
                &round.materials,
                "require_decision",
            );
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::RequireDecision {
                    reason: reason.to_string(),
                },
                rework_units: BTreeSet::new(),
                reopen_reviews: BTreeSet::new(),
                keep: round.materials.clone(),
                charge_rework: false,
                history_only,
            });
        }

        // Compute affected reviews & kept materials
        let mut reopen_reviews = BTreeSet::new();
        for uid in &resolved_rework_targets {
            if let Some(reviews) = round.affected_reviews.get(uid) {
                reopen_reviews.extend(reviews.iter().cloned());
            }
        }
        let keep: BTreeMap<String, MaterialVersion> = round
            .materials
            .iter()
            .filter(|(uid, _)| !resolved_rework_targets.contains(*uid))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        // Chat review with handoff available -> AwaitHandoff first (charges 0 rework until accepted)
        if input.source == ReviewSource::ChatReview && input.handoff_available {
            let decision_key = encode_decision_key(
                &order.space_id,
                &order.id,
                &round.id,
                &round.materials,
                "await_handoff",
            );
            if input.consumed_decisions.contains(&decision_key) {
                return Ok(ReviewDecision {
                    decision_key,
                    action: ReviewAction::HistoryOnly,
                    rework_units: BTreeSet::new(),
                    reopen_reviews: BTreeSet::new(),
                    keep: round.materials.clone(),
                    charge_rework: false,
                    history_only,
                });
            }
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::AwaitHandoff,
                rework_units: resolved_rework_targets,
                reopen_reviews,
                keep,
                charge_rework: false,
                history_only,
            });
        }

        let decision_key = encode_decision_key(
            &order.space_id,
            &order.id,
            &round.id,
            &round.materials,
            "rework",
        );
        if input.consumed_decisions.contains(&decision_key) {
            return Ok(ReviewDecision {
                decision_key,
                action: ReviewAction::HistoryOnly,
                rework_units: BTreeSet::new(),
                reopen_reviews: BTreeSet::new(),
                keep: round.materials.clone(),
                charge_rework: false,
                history_only,
            });
        }
        return Ok(ReviewDecision {
            decision_key,
            action: ReviewAction::Rework,
            rework_units: resolved_rework_targets,
            reopen_reviews,
            keep,
            charge_rework: true,
            history_only,
        });
    }

    // 6. Priority 3: Uncertain -> RequireDecision
    if aggregated.verdict.as_deref() != Some("approved") {
        let decision_key = encode_decision_key(
            &order.space_id,
            &order.id,
            &round.id,
            &round.materials,
            "require_decision",
        );
        return Ok(ReviewDecision {
            decision_key,
            action: ReviewAction::RequireDecision {
                reason: "uncertain_review_verdict".to_string(),
            },
            rework_units: BTreeSet::new(),
            reopen_reviews: BTreeSet::new(),
            keep: round.materials.clone(),
            charge_rework: false,
            history_only,
        });
    }

    // 7. Priority 4: Unanimous Approved -> reuse domain/work/decider stage advance rules
    let decision_key = encode_decision_key(
        &order.space_id,
        &order.id,
        &round.id,
        &round.materials,
        "advance",
    );
    if input.consumed_decisions.contains(&decision_key) {
        return Ok(ReviewDecision {
            decision_key,
            action: ReviewAction::HistoryOnly,
            rework_units: BTreeSet::new(),
            reopen_reviews: BTreeSet::new(),
            keep: round.materials.clone(),
            charge_rework: false,
            history_only,
        });
    }

    let advance = match decide_after_stage_complete(order, stage_idx) {
        StageAdvanceDecision::AdvanceToStage(idx) => StageAdvance::AdvanceToStage(idx),
        StageAdvanceDecision::PauseForStageGate(idx) => StageAdvance::PauseForStageGate(idx),
        StageAdvanceDecision::ReadyToDeliver => StageAdvance::ReadyToDeliver,
        StageAdvanceDecision::AutoDeliver => StageAdvance::AutoDeliver,
    };

    Ok(ReviewDecision {
        decision_key,
        action: ReviewAction::Advance(advance),
        rework_units: BTreeSet::new(),
        reopen_reviews: BTreeSet::new(),
        keep: round.materials.clone(),
        charge_rework: false,
        history_only,
    })
}

fn materials_match_round(report_mats: &Materials, round_mats: &Materials) -> bool {
    if report_mats.is_empty() {
        return false;
    }
    for (unit_id, r_mat) in report_mats {
        let Some(expected) = round_mats.get(unit_id) else {
            return false;
        };
        if r_mat.resource_id != expected.resource_id || r_mat.version != expected.version {
            return false;
        }
    }
    true
}

#[cfg(test)]
#[path = "decision_tests.rs"]
mod tests;
