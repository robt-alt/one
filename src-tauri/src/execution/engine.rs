use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::execution::ports::{
    AttemptKey, Clock, CommitReceipt, EngineCommand, ExecutorRegistry, NodeContext, NodeKind,
    NodeOutcome, Probe, RunWaveObserver, WorkLifecycleHooks,
};
use crate::execution::store::{
    self, DueNodeCursor, ReportApplied, RunSnapshot, DUE_SCAN_PAGE_SIZE,
};
use crate::execution::wire::{
    GrantSnapshot, Interruption, Observed, RecoveryMode, WaitScope, V1,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;

/// Wake signal delivered to the background scheduler loop after commits or external completions.
#[derive(Debug, Clone)]
pub struct WakeSignal {
    pub space_id: String,
    pub run_id: String,
    pub cause: String,
    pub hint_node_id: Option<String>,
}

/// Summary returned by `ExecutionEngine::recover_on_startup`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub reconciled_attempts: usize,
    pub manual_interruption_waits: Vec<String>,
    pub auto_handed_over_nodes: usize,
}

/// Business-agnostic DAG execution engine backed solely by SQLite Block A tables and
/// pluggable `NodeExecutor` implementations (02#engine / D69 / A214).
pub struct ExecutionEngine {
    db: Database,
    registry: Arc<ExecutorRegistry>,
    clock: Arc<dyn Clock>,
    boot_instance: String,
    hooks: Option<Arc<dyn WorkLifecycleHooks>>,
    wave_observer: Arc<OnceLock<Weak<dyn RunWaveObserver>>>,
    fence_seq: AtomicI64,
    wake_tx: mpsc::UnboundedSender<WakeSignal>,
    wake_rx: Mutex<Option<mpsc::UnboundedReceiver<WakeSignal>>>,
    active_cancellations: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    active_stepping_runs: Arc<Mutex<HashSet<String>>>,
    pending_rewakes: Arc<Mutex<HashMap<String, String>>>,
}

impl ExecutionEngine {
    pub fn new(
        db: Database,
        registry: Arc<ExecutorRegistry>,
        clock: Arc<dyn Clock>,
        boot_instance: impl Into<String>,
    ) -> Self {
        let (wake_tx, wake_rx) = mpsc::unbounded_channel();
        Self {
            db,
            registry,
            clock,
            boot_instance: boot_instance.into(),
            hooks: None,
            wave_observer: Arc::new(OnceLock::new()),
            fence_seq: AtomicI64::new(1),
            wake_tx,
            wake_rx: Mutex::new(Some(wake_rx)),
            active_cancellations: Arc::new(Mutex::new(HashMap::new())),
            active_stepping_runs: Arc::new(Mutex::new(HashSet::new())),
            pending_rewakes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_hooks(mut self, hooks: Arc<dyn WorkLifecycleHooks>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    pub fn set_wave_observer(&self, observer: Weak<dyn RunWaveObserver>) {
        let _ = self.wave_observer.set(observer);
    }

    pub fn boot_instance(&self) -> &str {
        &self.boot_instance
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn registered_kinds(&self) -> BTreeSet<NodeKind> {
        self.registry.registered_kinds()
    }

    fn next_fence(&self) -> i64 {
        self.fence_seq.fetch_add(1, Ordering::Relaxed)
    }

    pub fn notify_wake(&self, space_id: impl Into<String>, run_id: impl Into<String>, cause: &str) {
        let _ = self.wake_tx.send(WakeSignal {
            space_id: space_id.into(),
            run_id: run_id.into(),
            cause: cause.to_string(),
            hint_node_id: None,
        });
    }

    /// Execute one state-mutating `EngineCommand` inside a single `BEGIN IMMEDIATE` transaction,
    /// firing any registered `WorkLifecycleHooks` in the SAME transaction and emitting wake /
    /// cancellation signals only AFTER commit.
    pub fn execute_command(&self, cmd: EngineCommand) -> AppResult<CommitReceipt> {
        let now = self.clock.unix_seconds();
        let registered = self.registry.registered_kinds();
        let boot = self.boot_instance.clone();
        let hooks = self.hooks.clone();
        let space_id = cmd.space_id.clone();
        let run_id = cmd.run_id.clone();
        let should_signal_cancel = matches!(
            &cmd.action,
            crate::execution::ports::EngineAction::Cancel { .. }
                | crate::execution::ports::EngineAction::Pause(
                    crate::execution::wire::PauseSource {
                        mode: crate::execution::wire::PauseMode::Immediate,
                        ..
                    }
                )
        );

        let receipt = self.db.write_tx(|tx| {
            let receipt = store::apply_command_in_tx(tx, &cmd, now, &boot, &registered)?;
            if let Some(h) = &hooks {
                h.record_effects_in_tx(tx, &cmd, &receipt)?;
            }
            Ok(receipt)
        })?;

        if should_signal_cancel {
            self.signal_cancel_for_run(&space_id, &run_id);
        }
        self.notify_wake(space_id, receipt.run_id.clone(), "command_committed");
        Ok(receipt)
    }

    /// Signal active in-process cancellation receivers for any active attempt in `run_id`.
    pub fn signal_cancel_for_run(&self, space_id: &str, run_id: &str) {
        if let Ok(Some(snap)) = self.snapshot(space_id, run_id) {
            let map = self
                .active_cancellations
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for att in &snap.attempts {
                if matches!(att.phase.as_str(), "claimed" | "started" | "waiting" | "unknown") {
                    if let Some(tx) = map.get(&att.attempt_id) {
                        let _ = tx.send(true);
                    }
                }
            }
        }
    }

    /// Signal cancellation to ALL currently executing in-process attempts (used on graceful shutdown).
    pub fn cancel_all_active_in_process(&self) -> usize {
        let map = self
            .active_cancellations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let count = map.len();
        for tx in map.values() {
            let _ = tx.send(true);
        }
        count
    }

    /// Return true if `run_id` currently has an in-process executing node attempt.
    pub fn has_active_attempt_for_run(&self, space_id: &str, run_id: &str) -> bool {
        if let Ok(Some(snap)) = self.snapshot(space_id, run_id) {
            let map = self
                .active_cancellations
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            return snap.attempts.iter().any(|att| {
                matches!(att.phase.as_str(), "claimed" | "started" | "waiting" | "unknown")
                    && map.contains_key(&att.attempt_id)
            });
        }
        false
    }

    /// Read a consistent `RunSnapshot` in an isolated read-only snapshot transaction (D84).
    pub fn snapshot(&self, space_id: &str, run_id: &str) -> AppResult<Option<RunSnapshot>> {
        let sid = space_id.to_string();
        let rid = run_id.to_string();
        self.db
            .read_snapshot(move |tx| store::load_run_snapshot_in_tx(tx, &sid, &rid))
    }

    /// Startup crash recovery protocol (D83 / T-P0-01 / T-P2-04):
    /// 1. Reconcile active attempts owned by prior dead `owner_instance` values via `NodeExecutor::reconcile`.
    /// 2. Detect between-step ready nodes whose `dispatch_boot != self.boot_instance`.
    /// 3. Apply `Manual` (open run-level `interrupted` wait blocking claims) vs `SmartAuto` (resume/handover).
    pub async fn recover_on_startup(&self) -> AppResult<RecoveryReport> {
        let mut report = RecoveryReport::default();
        let now = self.clock.unix_seconds();
        let registered = self.registry.registered_kinds();

        // Step 1: Independent drain scan over ALL active attempts (including paused/cancelled/frozen).
        let active_attempts = self
            .db
            .read_snapshot(|tx| store::scan_active_attempts_in_tx(tx, DUE_SCAN_PAGE_SIZE))?;

        let mut manual_sources_by_run: BTreeMap<(String, String), Vec<Interruption>> = BTreeMap::new();

        for item in active_attempts {
            if item.owner_instance.as_deref() == Some(self.boot_instance.as_str()) {
                continue;
            }
            let Some(snap) = self.snapshot(&item.space_id, &item.run_id)? else {
                continue;
            };
            let Some(node_spec) = snap.plan.nodes.iter().find(|n| n.node_id == item.node_id) else {
                continue;
            };
            let kind = NodeKind::from_spec(&node_spec.spec);
            let Some(executor) = self.registry.get(kind) else {
                continue;
            };

            let key = crate::execution::ports::AttemptKey {
                run_id: item.run_id.clone(),
                node_id: item.node_id.clone(),
                generation: item.generation,
                attempt_id: item.attempt_id.clone(),
                owner_instance: item.owner_instance.clone().unwrap_or_default(),
                fence: item.fence,
            };
            let probe = Probe {
                key: key.clone(),
                operation_id: item.attempt_id.clone(),
                evidence_ids: Vec::new(),
            };
            let obs = executor.reconcile(probe).await?;
            report.reconciled_attempts += 1;

            match obs.state {
                Observed::Succeeded => {
                    if let Some(outcome) = obs.outcome {
                        let ev_id = format!("reconcile:{}:{}", self.boot_instance, item.attempt_id);
                        let _ = self.db.write_tx(|tx| {
                            store::report_attempt_in_tx(
                                tx,
                                &item.space_id,
                                &key,
                                &ev_id,
                                &outcome,
                                now,
                                &self.boot_instance,
                                &registered,
                            )
                        })?;
                    }
                }
                Observed::NotIssued => {
                    if snap.run.config.recovery.mode == RecoveryMode::Manual
                        && !store::is_terminal_run_status(snap.run.status)
                    {
                        manual_sources_by_run
                            .entry((item.space_id.clone(), item.run_id.clone()))
                            .or_default()
                            .push(Interruption {
                                owner_instance: item.owner_instance.clone().unwrap_or_default(),
                                action_id: format!("attempt:{}", item.attempt_id),
                                node_id: item.node_id.clone(),
                                generation: item.generation,
                                attempt_id: Some(item.attempt_id.clone()),
                                fence: Some(item.fence),
                                operation_id: None,
                            });
                    }
                    // Settle unissued dead attempt and reset node to unready/ready
                    let _ = self.db.write_tx(|tx| {
                        store::drain_attempt_in_tx(
                            tx,
                            &item.space_id,
                            &key,
                            "interrupted",
                            now,
                            &self.boot_instance,
                            &registered,
                        )?;
                        tx.execute(
                            "UPDATE execution_node_runs
                             SET status='unready', current_attempt_id=NULL, revision=revision+1, updated_at=?1
                             WHERE run_id=?2 AND node_id=?3 AND current_attempt_id=?4",
                            rusqlite::params![now, item.run_id, item.node_id, item.attempt_id],
                        )?;
                        store::recompute_graph_in_tx(
                            tx,
                            &item.space_id,
                            &item.run_id,
                            now,
                            &self.boot_instance,
                            &format!("recover:{}", item.attempt_id),
                            &registered,
                        )?;
                        Ok(())
                    })?;
                }
                Observed::Failed => {
                    if let Some(outcome) = obs.outcome {
                        let ev_id = format!("reconcile_fail:{}:{}", self.boot_instance, item.attempt_id);
                        let _ = self.db.write_tx(|tx| {
                            store::report_attempt_in_tx(
                                tx,
                                &item.space_id,
                                &key,
                                &ev_id,
                                &outcome,
                                now,
                                &self.boot_instance,
                                &registered,
                            )
                        })?;
                    }
                    if snap.run.config.recovery.mode == RecoveryMode::Manual
                        && !store::is_terminal_run_status(snap.run.status)
                    {
                        manual_sources_by_run
                            .entry((item.space_id.clone(), item.run_id.clone()))
                            .or_default()
                            .push(Interruption {
                                owner_instance: item.owner_instance.clone().unwrap_or_default(),
                                action_id: format!("attempt_failed:{}", item.attempt_id),
                                node_id: item.node_id.clone(),
                                generation: item.generation,
                                attempt_id: Some(item.attempt_id.clone()),
                                fence: Some(item.fence),
                                operation_id: None,
                            });
                    }
                }
                Observed::Unknown => {
                    let ev_id = format!("reconcile_unknown:{}:{}", self.boot_instance, item.attempt_id);
                    let wait = NodeOutcome::Waiting(WaitScope::OutcomeUnknown {
                        v: V1,
                        operation_id: item.attempt_id.clone(),
                    });
                    let _ = self.db.write_tx(|tx| {
                        store::report_attempt_in_tx(
                            tx,
                            &item.space_id,
                            &key,
                            &ev_id,
                            &wait,
                            now,
                            &self.boot_instance,
                            &registered,
                        )
                    })?;
                }
                Observed::InFlight => {
                    // Keep tracking in-flight operation without issuing duplicate work!
                    let _ = self.db.write_tx(|tx| {
                        tx.execute(
                            "UPDATE execution_node_runs SET next_check_at=?1, updated_at=?2
                             WHERE run_id=?3 AND node_id=?4",
                            rusqlite::params![now + 15.0, now, item.run_id, item.node_id],
                        )?;
                        Ok(())
                    })?;
                }
            }
        }

        // Step 2: Detect between-step ready nodes whose `dispatch_boot != self.boot_instance`
        let boot = self.boot_instance.clone();
        let stale_ready = self
            .db
            .read_snapshot(move |tx| store::scan_stale_ready_nodes_in_tx(tx, &boot))?;

        for item in stale_ready {
            match item.recovery_mode {
                RecoveryMode::Manual => {
                    manual_sources_by_run
                        .entry((item.space_id.clone(), item.run_id.clone()))
                        .or_default()
                        .push(Interruption {
                            owner_instance: item.dispatch_boot,
                            action_id: item.action_id,
                            node_id: item.node_id,
                            generation: item.generation,
                            attempt_id: None,
                            fence: None,
                            operation_id: None,
                        });
                }
                RecoveryMode::SmartAuto => {
                    self.db.write_tx(|tx| {
                        store::handover_ready_node_boot_in_tx(
                            tx,
                            &item.run_id,
                            &item.node_id,
                            &item.action_id,
                            &self.boot_instance,
                            now,
                        )
                    })?;
                    report.auto_handed_over_nodes += 1;
                }
            }
        }

        // Step 3: Persist manual-mode interruption waits (merged per run via execution_one_interruption)
        for ((space_id, run_id), sources) in manual_sources_by_run {
            let wait_id = self.db.write_tx(|tx| {
                store::record_interruption_in_tx(tx, &space_id, &run_id, sources.clone(), now)
            })?;
            if let Some(wid) = wait_id {
                report.manual_interruption_waits.push(wid);
            }
        }

        Ok(report)
    }

    /// Claim all currently ready nodes for `run_id` and spawn them into `join_set` without blocking
    /// already in-flight sibling tasks.
    fn spawn_ready_claims(
        &self,
        space_id: &str,
        run_id: &str,
        join_set: &mut tokio::task::JoinSet<(AttemptKey, AppResult<NodeOutcome>)>,
    ) -> AppResult<(usize, Option<(String, String)>)> {
        let Some(snap) = self.snapshot(space_id, run_id)? else {
            return Ok((0, None));
        };
        if store::is_terminal_run_status(snap.run.status) || !snap.run.pause_sources.is_empty() {
            return Ok((0, None));
        }
        if snap.open_waits.iter().any(|w| w.node_id.is_none()) {
            // Run-level wait (e.g. manual interruption) blocks ALL new claims (D83 rule 4)!
            return Ok((0, None));
        }

        let ready_candidates: Vec<(String, i64, i64)> = snap
            .nodes
            .values()
            .filter(|n| n.status == "ready")
            .map(|n| (n.node_id.clone(), n.revision, n.generation))
            .collect();

        if ready_candidates.is_empty() {
            return Ok((0, Some((snap.run.source_kind, snap.run.source_id))));
        }

        let mut claimed = Vec::new();
        let now = self.clock.unix_seconds();

        for (node_id, node_rev, generation) in ready_candidates {
            let fence = self.next_fence();
            let claim_res = self.db.write_tx(|tx| {
                store::claim_ready_node_in_tx(
                    tx,
                    space_id,
                    run_id,
                    &node_id,
                    snap.run.revision,
                    snap.run.plan_version,
                    node_rev,
                    generation,
                    &self.boot_instance,
                    fence,
                    now,
                )
            })?;
            if let Some(c) = claim_res {
                claimed.push(c);
            }
        }

        if claimed.is_empty() {
            return Ok((0, Some((snap.run.source_kind, snap.run.source_id))));
        }

        let mut spawned = 0usize;
        for item in claimed {
            let kind = NodeKind::from_spec(&item.node.spec);
            let Some(executor) = self.registry.get(kind) else {
                continue;
            };

            // Separate first-start commit (02#engine step 2)
            let start_now = self.clock.unix_seconds();
            let started = self.db.write_tx(|tx| {
                store::mark_attempt_started_in_tx(tx, space_id, &item.key, start_now)
            })?;
            if !started {
                // Pause/cancel arrived between claim and first start -> do not invoke executor!
                continue;
            }

            let (cancel_tx, cancel_rx) = watch::channel(false);
            {
                let mut map = self.active_cancellations.lock().expect("cancel map poisoned");
                map.insert(item.key.attempt_id.clone(), cancel_tx);
            }

            let ctx = NodeContext {
                key: item.key.clone(),
                space_id: item.space_id.clone(),
                node: item.node.clone(),
                inputs: item.inputs.clone(),
                authority: GrantSnapshot {
                    v: V1,
                    actor_id: "core".to_string(),
                    grant_revision: 1,
                    grant_refs: Vec::new(),
                    capability_ids: Vec::new(),
                    resource_ids: Vec::new(),
                    materials: BTreeMap::new(),
                    visible_history_refs: Vec::new(),
                },
                cancelled: cancel_rx,
            };

            let active_map = self.active_cancellations.clone();
            let key = item.key.clone();
            join_set.spawn(async move {
                let res = executor.execute(ctx).await;
                active_map
                    .lock()
                    .expect("cancel map poisoned")
                    .remove(&key.attempt_id);
                (key, res)
            });
            spawned += 1;
        }

        Ok((spawned, Some((snap.run.source_kind, snap.run.source_id))))
    }

    fn report_joined_attempt(
        &self,
        space_id: &str,
        joined: Result<(AttemptKey, AppResult<NodeOutcome>), tokio::task::JoinError>,
        registered: &BTreeSet<NodeKind>,
    ) -> AppResult<(Option<String>, bool)> {
        let (key, outcome_res) = joined
            .map_err(|e| AppError::internal(format!("node executor task panicked: {e}")))?;
        let outcome = match outcome_res {
            Ok(o) => o,
            Err(app_err) => NodeOutcome::Failed(crate::execution::wire::Failure {
                v: V1,
                code: app_err.code,
                detail: if app_err.detail.is_empty() {
                    None
                } else {
                    Some(app_err.detail)
                },
                evidence_ids: Vec::new(),
            }),
        };
        let is_failed = matches!(outcome, NodeOutcome::Failed(_));
        let report_now = self.clock.unix_seconds();
        let ev_id = uid("ev");
        let applied = self.db.write_tx(|tx| {
            store::report_attempt_in_tx(
                tx,
                space_id,
                &key,
                &ev_id,
                &outcome,
                report_now,
                &self.boot_instance,
                registered,
            )
        })?;
        if let ReportApplied::Applied { .. } = applied {
            Ok((Some(key.node_id), is_failed))
        } else {
            Ok((None, is_failed))
        }
    }

    /// Execute one wave of ready nodes for `run_id` cleanly (claiming, starting, reporting each
    /// completion as soon as it finishes, and notifying `wave_observer`).
    pub async fn step_once(&self, space_id: &str, run_id: &str) -> AppResult<usize> {
        let mut join_set = tokio::task::JoinSet::new();
        let (executed_count, source_meta) = self.spawn_ready_claims(space_id, run_id, &mut join_set)?;
        if executed_count == 0 {
            return Ok(0);
        }

        let registered = self.registry.registered_kinds();
        let mut settled_node_ids = Vec::with_capacity(executed_count);
        let mut any_failed = false;

        while let Some(joined) = join_set.join_next().await {
            let (nid_opt, failed) = self.report_joined_attempt(space_id, joined, &registered)?;
            if failed {
                any_failed = true;
            }
            if let Some(nid) = nid_opt {
                settled_node_ids.push(nid);
            }
        }

        if !settled_node_ids.is_empty() {
            if let Some((source_kind, source_id)) = source_meta {
                if let Some(obs) = self.wave_observer.get().and_then(Weak::upgrade) {
                    obs.on_wave_settled(
                        space_id.to_string(),
                        run_id.to_string(),
                        source_kind,
                        source_id,
                        settled_node_ids,
                        any_failed,
                    )
                    .await;
                }
            }
            self.notify_wake(space_id, run_id, "attempt_reported");
        }

        Ok(executed_count)
    }

    /// Drive a run continuously until no ready or in-flight nodes remain — advancing fast branches
    /// immediately as each task settles without head-of-line blocking on slower parallel siblings (`A129`).
    pub async fn run_until_idle(&self, space_id: &str, run_id: &str) -> AppResult<RunSnapshot> {
        let mut join_set = tokio::task::JoinSet::new();
        let registered = self.registry.registered_kinds();

        for _ in 0..256 {
            let (_, source_meta) = self.spawn_ready_claims(space_id, run_id, &mut join_set)?;
            let Some(joined) = join_set.join_next().await else {
                break;
            };
            let (nid_opt, failed) = self.report_joined_attempt(space_id, joined, &registered)?;
            if let Some(nid) = nid_opt {
                if let Some((source_kind, source_id)) = source_meta {
                    if let Some(obs) = self.wave_observer.get().and_then(Weak::upgrade) {
                        obs.on_wave_settled(
                            space_id.to_string(),
                            run_id.to_string(),
                            source_kind,
                            source_id,
                            vec![nid],
                            failed,
                        )
                        .await;
                    }
                }
                self.notify_wake(space_id, run_id, "attempt_reported");
            }
        }
        self.snapshot(space_id, run_id)?
            .ok_or_else(|| AppError::not_found("execution.run_not_found"))
    }

    /// Execute one full cursor-paginated `due-scan` sweep across all open runs (02#due-scan).
    pub async fn run_due_scan_once(&self) -> AppResult<usize> {
        let now = self.clock.unix_seconds();
        let mut cursor: Option<DueNodeCursor> = None;
        let mut seen_runs: BTreeSet<(String, String)> = BTreeSet::new();

        loop {
            let cur_clone = cursor.clone();
            let page = self.db.read_snapshot(move |tx| {
                store::scan_due_nodes_in_tx(tx, now, cur_clone.as_ref(), DUE_SCAN_PAGE_SIZE)
            })?;
            if page.is_empty() {
                break;
            }
            for item in &page {
                if let Ok(Some(space_id)) = self.db.read_snapshot({
                    let rid = item.run_id.clone();
                    move |tx| {
                        let sid: Option<String> = tx
                            .query_row(
                                "SELECT space_id FROM execution_runs WHERE run_id=?1",
                                rusqlite::params![rid],
                                |r| r.get(0),
                            )
                            .ok();
                        Ok(sid)
                    }
                }) {
                    seen_runs.insert((space_id, item.run_id.clone()));
                }
            }
            if page.len() < DUE_SCAN_PAGE_SIZE {
                break;
            }
            cursor = page.last().cloned();
        }

        let mut total = 0;
        for (space_id, run_id) in seen_runs {
            total += self.step_once(&space_id, &run_id).await?;
        }
        Ok(total)
    }

    /// Spawn one concurrent per-run driver if `run_id` is not already stepping; if it IS already
    /// stepping, record a pending rewake so it immediately re-checks after its current wave settles.
    /// Guarantees true multi-run parallelism across independent runs with strict per-run barriers!
    fn dispatch_run_worker(
        self: &Arc<Self>,
        space_id: String,
        run_id: String,
        tracker: Option<&TaskTracker>,
    ) {
        {
            let mut active = self
                .active_stepping_runs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !active.insert(run_id.clone()) {
                self.pending_rewakes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(run_id, space_id);
                return;
            }
        }
        let engine = self.clone();
        let fut = async move {
            let mut cur_space = space_id;
            loop {
                let mut steps = 0usize;
                loop {
                    match engine.step_once(&cur_space, &run_id).await {
                        Ok(0) => break,
                        Ok(_) => {
                            steps += 1;
                            if steps >= 64 {
                                break;
                            }
                        }
                        Err(err) => {
                            tracing::warn!("[execution] step_once failed for {}: {}", run_id, err);
                            break;
                        }
                    }
                }
                let next_space = {
                    let mut active = engine
                        .active_stepping_runs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let rewoken = engine
                        .pending_rewakes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&run_id);
                    if rewoken.is_none() {
                        active.remove(&run_id);
                    }
                    rewoken
                };
                match next_space {
                    Some(sp) => cur_space = sp,
                    None => break,
                }
            }
        };
        if let Some(tr) = tracker {
            tr.spawn(fut);
        } else {
            tokio::spawn(fut);
        }
    }

    /// Spawn the event-driven + independent 15-second due-scan background loop (02#due-scan).
    pub fn start_background_loop(
        self: Arc<Self>,
        shutdown: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let rx_opt = self
            .wake_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        tokio::spawn(async move {
            self.run_background_loop_inner(rx_opt, shutdown, None).await;
        })
    }

    /// Spawn the background loop AND every per-run worker inside `tracker` so `CoreRuntime::shutdown()`
    /// can await complete task drain before closing SQLite (`T-P0-05` / `N-P1-01`).
    pub fn start_background_loop_tracked(
        self: Arc<Self>,
        shutdown: CancellationToken,
        tracker: &TaskTracker,
    ) {
        let rx_opt = self
            .wake_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let worker_tracker = tracker.clone();
        tracker.spawn(async move {
            self.run_background_loop_inner(rx_opt, shutdown, Some(worker_tracker))
                .await;
        });
    }

    async fn run_background_loop_inner(
        self: Arc<Self>,
        rx_opt: Option<mpsc::UnboundedReceiver<WakeSignal>>,
        shutdown: CancellationToken,
        worker_tracker: Option<TaskTracker>,
    ) {
        let Some(mut wake_rx) = rx_opt else {
            return;
        };
        let mut due_interval = tokio::time::interval(Duration::from_secs(15));
        due_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    break;
                }
                Some(sig) = wake_rx.recv() => {
                    self.dispatch_run_worker(sig.space_id, sig.run_id, worker_tracker.as_ref());
                }
                _ = due_interval.tick() => {
                    if let Err(err) = self.run_due_scan_once().await {
                        tracing::warn!("[execution] due-scan failed: {}", err);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
