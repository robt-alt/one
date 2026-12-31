use futures_util::future::BoxFuture;
use rusqlite::{params, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::application::work::unit_runner::{execute_work_unit, UnitRunOutcome};
use crate::domain::work::decider::find_preceding_produce_stage_index;
use crate::domain::work::{WorkOrder, WorkStageKind, WorkStageStatus, WorkUnitStatus};
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    EngineAction, EngineCommand, ExecutorRegistry, RunWaveObserver, SystemClock,
};
use crate::execution::wire::{
    decode_strict_str, PauseMode, PauseSource, PauseTarget, PlanDecision, RecoveryMode, V1,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::work::executor::{
    AgentTurnOutput, BoundWorkUnitRunner, HumanNodeExecutor, TaskNodeExecutor,
};
use crate::work::intake::{persist_node_bindings_in_tx, WorkIntakeService};
use crate::work::planning::convert::convert_order_to_plan;

use super::WorkService;

/// Bridges the business-agnostic `ExecutionEngine` + `ProductionAgentTurnDriver` directly to
/// `WorkService`'s unit execution and stage-boundary settlement without introducing any reverse
/// dependency from `execution/` or `work/` into `application/`.
#[derive(Clone)]
pub struct WorkEngineBridge {
    work: WorkService,
    settled_outcomes: Arc<Mutex<HashMap<String, Vec<UnitRunOutcome>>>>,
}

impl WorkEngineBridge {
    pub fn new(work: WorkService) -> Self {
        Self {
            work,
            settled_outcomes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn push_outcome(&self, order_id: &str, outcome: UnitRunOutcome) {
        self.settled_outcomes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(order_id.to_string())
            .or_default()
            .push(outcome);
    }

    fn drain_outcomes(&self, order_id: &str) -> Vec<UnitRunOutcome> {
        self.settled_outcomes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(order_id)
            .unwrap_or_default()
    }
}

impl BoundWorkUnitRunner for WorkEngineBridge {
    fn run_bound_unit(
        self: Arc<Self>,
        order_id: String,
        unit_id: String,
        _run_id: String,
        _node_id: String,
        _attempt_id: String,
        mut cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>> {
        Box::pin(async move {
            if *cancelled.borrow() {
                return Err(AppError::conflict("execution.cancelled"));
            }

            let order = self.work.get_order(&order_id)?;
            let (stage_idx, stage, unit) = order
                .stages
                .iter()
                .enumerate()
                .find_map(|(idx, st)| {
                    st.units
                        .iter()
                        .find(|u| u.id == unit_id)
                        .map(|u| (idx, st.clone(), u.clone()))
                })
                .ok_or_else(|| AppError::not_found("work.unit_not_found"))?;

            if stage.status == WorkStageStatus::Pending {
                let _ = self
                    .work
                    .work_repo
                    .update_stage_state(&stage.id, &WorkStageStatus::Running, None);
                if let Ok(fresh) = self.work.get_order(&order_id) {
                    self.work.emit_order_update(&fresh);
                }
            }

            let prior_stage = if stage.stage_kind == WorkStageKind::Review {
                find_preceding_produce_stage_index(&order.stages, stage_idx)
                    .and_then(|idx| order.stages.get(idx).cloned())
            } else if stage_idx > 0 {
                order.stages.get(stage_idx - 1).cloned()
            } else {
                None
            };

            let linked_docs = self.work.load_linked_docs_for_order(&order);
            let feedback = self.work.get_pending_rework_feedback(&order_id);

            let cancel_flag = Arc::new(AtomicBool::new(*cancelled.borrow()));
            let cancel_watcher_flag = cancel_flag.clone();
            let cancel_watcher = tokio::spawn(async move {
                while cancelled.changed().await.is_ok() {
                    if *cancelled.borrow() {
                        cancel_watcher_flag.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            });

            let unit_provider = self
                .work
                .agent_repo
                .get(&unit.agent_id)
                .ok()
                .flatten()
                .map(|a| a.provider)
                .unwrap_or_default();
            let _fg_guard = self.work.provider_activity.get().map(|h| {
                h.acquire_foreground(&unit_provider, &order.source_room_id, &unit.agent_id)
            });

            let source_room_id = order.source_room_id.clone();
            let unit_agent_id = unit.agent_id.clone();
            let out = execute_work_unit(
                self.work.paths.clone(),
                self.work.db.clone(),
                self.work.events.clone(),
                self.work.sidecar.clone(),
                self.work.platform_mcp(),
                self.work.interactions.get().cloned(),
                order,
                stage,
                unit,
                linked_docs,
                prior_stage,
                feedback,
                cancel_flag.clone(),
            )
            .await;

            cancel_watcher.abort();

            if !source_room_id.trim().is_empty() && !unit_agent_id.trim().is_empty() {
                let _ = crate::infra::sqlite::room_repo::RoomRepo::new(self.work.db.clone())
                    .touch_member_activity(&source_room_id, &unit_agent_id, now_epoch());
            }

            let succeeded = out.succeeded;
            let summary = out.summary.clone();
            let reply_text = out.reply_text.clone();
            let err_msg = out.error.clone();
            let was_cancelled = cancel_flag.load(Ordering::Relaxed);
            self.push_outcome(&order_id, out);

            if was_cancelled {
                return Err(AppError::conflict("execution.cancelled"));
            }
            if succeeded {
                Ok(AgentTurnOutput {
                    summary,
                    text: reply_text,
                    native_session_id: None,
                    native_turn_id: None,
                })
            } else {
                Err(AppError::with_detail(
                    "work.unit_failed",
                    if err_msg.trim().is_empty() {
                        "work unit execution failed".to_string()
                    } else {
                        err_msg
                    },
                ))
            }
        })
    }
}

impl RunWaveObserver for WorkEngineBridge {
    fn on_wave_settled(
        self: Arc<Self>,
        _space_id: String,
        run_id: String,
        source_kind: String,
        source_id: String,
        _settled_node_ids: Vec<String>,
        any_failed: bool,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            if source_kind != "work" {
                return;
            }
            let outcomes = self.drain_outcomes(&source_id);
            self.work
                .on_stage_wave_settled(&source_id, &run_id, any_failed, outcomes)
                .await;
        })
    }
}

impl WorkService {
    pub(super) fn effective_space_id(order: &WorkOrder) -> &str {
        let s = order.space_id.trim();
        if s.is_empty() {
            "space_default"
        } else {
            s
        }
    }

    pub(super) fn set_pending_rework_feedback(&self, order_id: &str, feedback: String) {
        self.pending_rework_feedback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(order_id.to_string(), feedback);
    }

    pub(super) fn get_pending_rework_feedback(&self, order_id: &str) -> Option<String> {
        self.pending_rework_feedback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(order_id)
            .cloned()
    }

    pub(super) fn clear_pending_rework_feedback(&self, order_id: &str) {
        self.pending_rework_feedback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(order_id);
    }

    /// Return the shared production `ExecutionEngine` wired by `AppServices`, or initialize a
    /// local DB-backed fallback engine for isolated unit tests constructing `WorkService::new` directly.
    pub(super) fn execution_engine_or_fallback(&self) -> Arc<ExecutionEngine> {
        if let Some(engine) = self.execution_engine.get() {
            return engine.clone();
        }
        let wf_exec = Arc::new(crate::workflows::WorkflowNodeExecutor::new(self.db.clone()));
        let mut reg = ExecutorRegistry::new();
        reg.register(Arc::new(HumanNodeExecutor));
        reg.register(Arc::new(TaskNodeExecutor::new(self.db.clone())));
        reg.register(wf_exec.clone());
        let fallback = Arc::new(ExecutionEngine::new(
            self.db.clone(),
            Arc::new(reg),
            Arc::new(SystemClock::new()),
            uid("test_core"),
        ));
        wf_exec.set_engine(Arc::downgrade(&fallback));
        let _ = self.execution_engine.set(fallback.clone());
        self.execution_engine
            .get()
            .cloned()
            .unwrap_or(fallback)
    }

    /// Lookup `work_orders.current_run_id` and its `execution_runs` status/plan_version/revision.
    fn lookup_order_run_state(
        &self,
        order_id: &str,
    ) -> Option<(String, String, String, i64, i64, String)> {
        let oid = order_id.to_string();
        self.db
            .read_snapshot(move |conn| {
                conn.query_row(
                    "SELECT r.space_id, r.run_id, r.status, r.plan_version, r.revision, r.pause_sources_json
                     FROM work_orders o
                     JOIN execution_runs r ON r.run_id = o.current_run_id
                     WHERE o.id = ?1",
                    params![oid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(AppError::from)
            })
            .ok()
            .flatten()
    }

    /// Unified single scheduling entry point replacing ALL legacy `spawn_pipeline` calls!
    /// - If `order` has an active non-terminal `ExecutionEngine` run: releases any pauses, syncs
    ///   newly appended stages (`UpdatePlan`) or reopens pending/rework units (`ReopenNodes`),
    ///   and wakes `ExecutionEngine`.
    /// - If `order` has no run yet OR its previous run is already terminal (`completed`/`failed`/`cancelled`):
    ///   creates a continuation run for ONLY the pending slice via `WorkIntakeService` (chaining
    ///   `previous_run_id` and preserving unaffected completed sibling units).
    pub(super) fn schedule_order_via_engine(
        &self,
        order_id: &str,
        source: &str,
        initial_feedback: Option<String>,
    ) -> AppResult<Option<String>> {
        if let Some(fb) = initial_feedback {
            self.set_pending_rework_feedback(order_id, fb);
        }
        let order = self.get_order(order_id)?;
        if order.stages.is_empty() {
            return Ok(None);
        }
        let engine = self.execution_engine_or_fallback();
        let space_id = Self::effective_space_id(&order).to_string();

        // Check existing linked run
        if let Some((run_space, run_id, status, plan_version, revision, pause_json)) =
            self.lookup_order_run_state(order_id)
        {
            let is_terminal = matches!(status.as_str(), "completed" | "failed" | "cancelled");
            if !is_terminal {
                // 1. Release any unreleased direct `work_pause_requests` on this order
                let unreleased_pauses: Vec<String> = self
                    .db
                    .read_snapshot({
                        let oid = order_id.to_string();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "SELECT pause_id FROM work_pause_requests
                                 WHERE order_id = ?1 AND released_at IS NULL",
                            )?;
                            let rows = stmt
                                .query_map(params![oid], |r| r.get::<_, String>(0))?
                                .collect::<Result<Vec<_>, _>>()?;
                            Ok(rows)
                        }
                    })
                    .unwrap_or_default();

                let now = now_epoch();
                let boot = engine.boot_instance().to_string();
                let registered = engine.registered_kinds();
                for pid in unreleased_pauses {
                    let _ = self.db.write_tx(|tx| {
                        crate::work::control::resume_order_pause_in_tx(
                            tx,
                            &run_space,
                            order_id,
                            &pid,
                            now,
                            &boot,
                            &registered,
                        )
                    });
                }

                // 2. Release any direct `PauseSource` entries (e.g. stage gates) still on the run
                if let Ok(sources) = decode_strict_str::<Vec<PauseSource>>(&pause_json) {
                    for ps in sources {
                        let _ = engine.execute_command(EngineCommand {
                            request_id: uid("wresume"),
                            space_id: run_space.clone(),
                            actor_id: "core".to_string(),
                            run_id: run_id.clone(),
                            expected_revision: None,
                            action: EngineAction::Resume {
                                pause_id: ps.pause_id,
                            },
                        });
                    }
                }

                // 3. Re-inspect run snapshot to check whether new stages were appended or units need reopen
                if let Ok(Some(snap)) = engine.snapshot(&run_space, &run_id) {
                    let stage_idx = order.current_stage_index.max(0) as usize;
                    let pending_unit_nodes: BTreeSet<String> = order
                        .stages
                        .get(stage_idx)
                        .map(|st| {
                            st.units
                                .iter()
                                .filter(|u| {
                                    matches!(
                                        u.status,
                                        WorkUnitStatus::Pending
                                            | WorkUnitStatus::ChangesRequested
                                            | WorkUnitStatus::Failed
                                    )
                                })
                                .map(|u| format!("unit:{}", u.id))
                                .collect()
                        })
                        .unwrap_or_default();

                    let has_missing_nodes = pending_unit_nodes
                        .iter()
                        .any(|nid| !snap.nodes.contains_key(nid));
                    if has_missing_nodes {
                        if let Ok(full_candidate) = convert_order_to_plan(&order) {
                            let mut retained_attempts = BTreeMap::new();
                            for (nid, nr) in &snap.nodes {
                                if let Some(ref eff) = nr.effective_attempt_id {
                                    retained_attempts.insert(nid.clone(), eff.clone());
                                }
                            }
                            let cmd = EngineCommand {
                                request_id: uid("wplan"),
                                space_id: run_space.clone(),
                                actor_id: "core".to_string(),
                                run_id: run_id.clone(),
                                expected_revision: Some(snap.run.revision),
                                action: EngineAction::UpdatePlan {
                                    base_version: snap.run.plan_version,
                                    candidate: full_candidate.plan,
                                    decision: PlanDecision {
                                        v: V1,
                                        actor_id: "core".to_string(),
                                        source_ref: format!("sync:{source}"),
                                        reason: format!("Sync appended stage(s) for `{}`", order.title),
                                        changed_nodes: pending_unit_nodes.iter().cloned().collect(),
                                        invalidated_nodes: Vec::new(),
                                        retained_attempts,
                                        approval_ref: None,
                                    },
                                },
                            };
                            if let Ok(receipt) = engine.execute_command(cmd) {
                                let _ = self.db.write_tx(|tx| {
                                    persist_node_bindings_in_tx(
                                        tx,
                                        &receipt.run_id,
                                        receipt.plan_version,
                                        order_id,
                                        &full_candidate.bindings,
                                    )
                                });
                            }
                        }
                    } else {
                        let nodes_to_reopen: BTreeSet<String> = pending_unit_nodes
                            .into_iter()
                            .filter(|nid| {
                                snap.nodes
                                    .get(nid)
                                    .map(|nr| {
                                        matches!(
                                            nr.status.as_str(),
                                            "completed" | "failed" | "cancelled" | "waiting"
                                        )
                                    })
                                    .unwrap_or(false)
                            })
                            .collect();
                        if !nodes_to_reopen.is_empty() {
                            let _ = engine.execute_command(EngineCommand {
                                request_id: uid("wreopen"),
                                space_id: run_space.clone(),
                                actor_id: "core".to_string(),
                                run_id: run_id.clone(),
                                expected_revision: None,
                                action: EngineAction::ReopenNodes {
                                    decision_id: uid("dec"),
                                    nodes: nodes_to_reopen,
                                },
                            });
                        }
                    }
                }

                let _ = (plan_version, revision);
                engine.notify_wake(&run_space, run_id.clone(), source);
                return Ok(Some(run_id));
            }
        }

        // No active run (or previous run already reached terminal state) -> start pending slice run!
        let recovery_mode = self
            .settings_repo
            .get("")
            .map(|s| crate::domain::settings::parse_recovery_mode(&s.interruption_recovery_mode))
            .unwrap_or(RecoveryMode::SmartAuto);
        let intake = WorkIntakeService::new(self.db.clone(), engine);
        match intake.start_or_attach_pending_slice_run(
            &order,
            source,
            &uid("req"),
            "core",
            recovery_mode,
        ) {
            Ok(attached) => Ok(Some(attached.run_id)),
            Err(err) => {
                // Keep non-fatal when no pending units exist (e.g. already settled stage)
                tracing::debug!(
                    "[work:engine_bridge] schedule_order_via_engine skipped for order={} space={}: {} {}",
                    order_id,
                    space_id,
                    err.code,
                    err.detail
                );
                Ok(None)
            }
        }
    }

    /// Pause a non-terminal linked run at a stage gate / review gate / upstream blocker so
    /// `ExecutionEngine` will NOT auto-claim downstream nodes until explicitly resumed.
    pub(super) fn pause_order_run_for_gate(&self, order_id: &str, gate_kind: &str) {
        let Some(engine) = self.execution_engine.get() else {
            return;
        };
        let Some((space_id, run_id, status, _, _, _)) = self.lookup_order_run_state(order_id)
        else {
            return;
        };
        if matches!(status.as_str(), "completed" | "failed" | "cancelled") {
            return;
        }
        let _ = engine.execute_command(EngineCommand {
            request_id: uid("wgate"),
            space_id,
            actor_id: "core".to_string(),
            run_id,
            expected_revision: None,
            action: EngineAction::Pause(PauseSource {
                v: V1,
                pause_id: format!("gate:{gate_kind}:{order_id}"),
                target: PauseTarget::Order {
                    order_id: order_id.to_string(),
                },
                mode: PauseMode::Graceful,
            }),
        });
    }

    /// Pause `order` (cascading to owned child orders via `work::control::pause_order_tree_in_tx`),
    /// signal immediate cancellation to active in-process attempts on `ExecutionEngine`, and clear
    /// any pending interactive prompts for `order`.
    pub(super) fn pause_order_via_engine(&self, order: &WorkOrder) {
        let space_id = Self::effective_space_id(order).to_string();
        let now = now_epoch();
        let subtree_ids: Vec<String> = self
            .db
            .write_tx(|tx| {
                let ids = crate::work::control::collect_owned_subtree_in_tx(
                    tx,
                    &space_id,
                    &order.id,
                )?;
                let _ = crate::work::control::pause_order_tree_in_tx(
                    tx,
                    &space_id,
                    &order.id,
                    "user",
                    PauseMode::Immediate,
                    now,
                )?;
                Ok(ids)
            })
            .unwrap_or_else(|_| vec![order.id.clone()]);
        if let Some(engine) = self.execution_engine.get() {
            for oid in &subtree_ids {
                if let Some((r_space, run_id, _, _, _, _)) = self.lookup_order_run_state(oid) {
                    engine.signal_cancel_for_run(&r_space, &run_id);
                }
            }
        }
        if let Some(hub) = self.interactions.get() {
            for oid in &subtree_ids {
                hub.cancel_for_order(oid);
            }
        }
    }

    /// Cancel `order_id`'s active `ExecutionEngine` run (if any), signal immediate in-process
    /// cancellation, and cancel pending interactive prompts.
    pub(super) fn cancel_order_via_engine(&self, order_id: &str, cause_ref: &str) {
        self.clear_pending_rework_feedback(order_id);
        if let Some(engine) = self.execution_engine.get() {
            if let Some((space_id, run_id, status, _, _, _)) = self.lookup_order_run_state(order_id)
            {
                if !matches!(status.as_str(), "completed" | "failed" | "cancelled") {
                    let _ = engine.execute_command(EngineCommand {
                        request_id: uid("wcancel"),
                        space_id: space_id.clone(),
                        actor_id: "core".to_string(),
                        run_id: run_id.clone(),
                        expected_revision: None,
                        action: EngineAction::Cancel {
                            cause_ref: cause_ref.to_string(),
                        },
                    });
                }
                engine.signal_cancel_for_run(&space_id, &run_id);
            }
        }
        if let Some(hub) = self.interactions.get() {
            hub.cancel_for_order(order_id);
        }
    }

    /// True if `order_id` currently has an active in-process attempt executing in `ExecutionEngine`.
    pub(super) fn is_order_actively_executing(&self, order_id: &str) -> bool {
        let Some(engine) = self.execution_engine.get() else {
            return false;
        };
        let Some((space_id, run_id, status, _, _, _)) = self.lookup_order_run_state(order_id)
        else {
            return false;
        };
        if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "paused") {
            return false;
        }
        engine.has_active_attempt_for_run(&space_id, &run_id)
    }

    /// Abort all active in-process work attempts cleanly via `ExecutionEngine` (invoked on shutdown).
    pub fn abort_all_running(&self) {
        if let Some(engine) = self.execution_engine.get() {
            let _ = engine.cancel_all_active_in_process();
        }
    }
}
