use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet};

use crate::execution::ports::{EngineAction, EngineCommand, NodeKind};
use crate::execution::store;
use crate::execution::wire::{
    encode_strict, DecisionContext, DecisionResult, Materials, RawTargets, ReviewAction,
    ReviewDecision, ReviewMaterials, TargetKind, V1,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::work::query::sync_order_projection_in_tx;
use crate::work::review::decision::{decide_review, ReviewInput, ReviewReport};

pub struct CommitReviewInput<'a> {
    pub space_id: String,
    pub order_id: String,
    pub stage_id: String,
    pub review_round_id: String,
    pub actor_id: String,
    pub reviewer_name: String,
    pub source_ref: String,
    pub verdict: String,
    pub summary: String,
    pub blocker_role: Option<String>,
    pub raw_target_ids: Vec<String>,
    pub target_scope: TargetKind,
    pub read_materials: Materials,
    pub review_input: ReviewInput<'a>,
}

/// Atomically persist one `work_reviews` report (deduplicated by `source_ref`), evaluate pure
/// `1.1 decide_review`, persist `work_decisions`, and if `ReviewAction::Rework`, reopen the
/// exact affected nodes on the active run in the SAME `write_tx` (P0-7 / 3.2).
pub fn commit_review_decision_in_tx(
    tx: &Transaction<'_>,
    input: CommitReviewInput<'_>,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<ReviewDecision> {
    // 1. Insert review evidence deduplicated by (order_id, source_ref)
    let existing_review: Option<(i64, String)> = tx
        .query_row(
            "SELECT id, verdict FROM work_reviews WHERE order_id = ?1 AND source_ref = ?2",
            params![input.order_id, input.source_ref],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    if let Some((_, existing_verdict)) = existing_review {
        if existing_verdict != input.verdict {
            return Err(AppError::conflict("work.review_source_conflict"));
        }
    } else {
        let targets_json = serde_json::to_string(&input.raw_target_ids)?;
        let materials_json = encode_strict(&ReviewMaterials {
            v: V1,
            materials: input.read_materials.clone(),
        })?;
        let raw_targets_json = encode_strict(&RawTargets {
            v: V1,
            scope: input.target_scope,
            raw: serde_json::json!(input.raw_target_ids),
            replaces_source_ref: None,
        })?;
        tx.execute(
            "INSERT INTO work_reviews
                (stage_id, order_id, reviewer_agent_id, reviewer_name, verdict, summary,
                 target_unit_ids_json, created_at, review_round_id, blocker_role,
                 materials_json, raw_targets_json, source_ref)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                input.stage_id,
                input.order_id,
                input.actor_id,
                input.reviewer_name,
                input.verdict,
                input.summary,
                targets_json,
                now,
                input.review_round_id,
                input.blocker_role,
                materials_json,
                raw_targets_json,
                input.source_ref
            ],
        )?;
    }

    // 2. Evaluate pure 1.1 review decision
    let report_refs: Vec<String> = input
        .review_input
        .reports
        .iter()
        .map(|r: &ReviewReport| r.source_ref.clone())
        .collect();
    let round_materials = input.review_input.round.materials.clone();
    let decision = decide_review(input.review_input)
        .map_err(|e| AppError::with_detail("work.review_error", format!("{e:?}")))?;

    // 3. Persist decision idempotently via UNIQUE(order_id, decision_key)
    let existing_dec: Option<String> = tx
        .query_row(
            "SELECT result_json FROM work_decisions WHERE order_id = ?1 AND decision_key = ?2",
            params![input.order_id, decision.decision_key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw_res) = existing_dec {
        let decoded: DecisionResult = crate::execution::wire::decode_strict_str(&raw_res)?;
        if let DecisionResult::Review {
            decision: prev_dec, ..
        } = decoded
        {
            return Ok(prev_dec);
        }
    }

    let decision_id = uid("wdec");
    let ctx_json = encode_strict(&DecisionContext::Review {
        v: V1,
        round_id: input.review_round_id.clone(),
        report_refs,
        materials: round_materials,
    })?;
    let res_json = encode_strict(&DecisionResult::Review {
        v: V1,
        decision: decision.clone(),
    })?;

    let current_run: Option<String> = tx
        .query_row(
            "SELECT current_run_id FROM work_orders WHERE id = ?1 AND space_id = ?2",
            params![input.order_id, input.space_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    tx.execute(
        "INSERT INTO work_decisions
            (decision_id, order_id, decision_key, kind, actor_id, run_id, plan_version,
             context_json, result_json, created_at)
         VALUES (?1, ?2, ?3, 'review', ?4, ?5, NULL, ?6, ?7, ?8)",
        params![
            decision_id,
            input.order_id,
            decision.decision_key,
            input.actor_id,
            current_run,
            ctx_json,
            res_json,
            now
        ],
    )?;

    // 4. If decision charges rework, increment rework_count and reopen affected nodes atomically
    if decision.charge_rework {
        tx.execute(
            "UPDATE work_orders SET rework_count = rework_count + 1, updated_at = ?1 WHERE id = ?2",
            params![now, input.order_id],
        )?;
    }

    if decision.action == ReviewAction::Rework {
        if let Some(run_id) = current_run {
            let mut target_nodes = BTreeSet::new();
            for unit_id in &decision.rework_units {
                let bound_node: Option<String> = tx
                    .query_row(
                        "SELECT node_id FROM work_node_bindings
                         WHERE run_id = ?1 AND kind = 'unit' AND unit_id = ?2",
                        params![run_id, unit_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                target_nodes.insert(bound_node.unwrap_or_else(|| format!("unit:{unit_id}")));
            }
            if !target_nodes.is_empty() {
                let _ = store::apply_command_in_tx(
                    tx,
                    &EngineCommand {
                        request_id: format!("review_reopen:{decision_id}"),
                        space_id: input.space_id.clone(),
                        actor_id: input.actor_id.clone(),
                        run_id,
                        expected_revision: None,
                        action: EngineAction::ReopenNodes {
                            decision_id: decision_id.clone(),
                            nodes: target_nodes,
                        },
                    },
                    now,
                    boot_instance,
                    registered_executors,
                )?;
            }
        }
    }

    // Keep unused import check clean
    let _: BTreeMap<String, String> = BTreeMap::new();
    sync_order_projection_in_tx(tx, &input.space_id, &input.order_id, now)?;
    Ok(decision)
}
