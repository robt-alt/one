use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, NaiveDateTime};
use rusqlite::{params, OptionalExtension};
use tokio_util::sync::CancellationToken;

use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::runtime::spawn_bg;
use crate::shared::time::now_epoch;
use crate::triggers::cron::{
    compute_period_window, evaluate_schedule_due_batch, format_fire_key,
    format_schedule_human_label, parse_fire_key, parse_hhmm, DueBatchDecision,
};
use crate::triggers::model::{
    default_timezone, SaveScheduleRuleInput, ScheduleDispatchPort, ScheduleNotificationRecord,
    ScheduleRule, ScheduleTriggerRecord, ScheduledAgentInstructionOutcome,
    ScheduledAgentInstructionRequest, ScheduledCreateTaskOutcome, ScheduledCreateTaskRequest,
    TriggerOnceResult,
};
use crate::triggers::store::{self, StoredScheduleRow};
use crate::workflows::{StartWorkflowRunInput, WorkflowService};

#[derive(Clone)]
pub struct TriggerService {
    db: Database,
    workflows: Arc<WorkflowService>,
    dispatcher: Option<Arc<dyn ScheduleDispatchPort>>,
}

impl TriggerService {
    pub fn new(db: Database, workflows: WorkflowService) -> Self {
        Self {
            db,
            workflows: Arc::new(workflows),
            dispatcher: None,
        }
    }

    pub fn with_dispatcher(mut self, dispatcher: Arc<dyn ScheduleDispatchPort>) -> Self {
        self.dispatcher = Some(dispatcher);
        self
    }

    pub fn resolve_space_id(&self, explicit: Option<&str>) -> AppResult<String> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(raw.to_string());
        }
        self.db
            .read_snapshot(|conn| Ok(Database::active_space_id_in_tx(conn)))
    }

    pub fn list_schedules(&self, space_id: Option<&str>) -> AppResult<Vec<ScheduleRule>> {
        let space = self.resolve_space_id(space_id)?;
        let rows = self
            .db
            .read_snapshot(|conn| store::list_schedules_in_tx(conn, &space))?;
        Ok(rows.into_iter().map(|r| r.rule).collect())
    }

    pub fn list_schedule_triggers(
        &self,
        space_id: Option<&str>,
        schedule_id: &str,
    ) -> AppResult<Vec<ScheduleTriggerRecord>> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::list_triggers_for_schedule_in_tx(conn, &space, schedule_id))
    }

    pub fn list_schedule_notifications(
        &self,
        space_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> AppResult<Vec<ScheduleNotificationRecord>> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::list_notifications_in_tx(conn, &space, schedule_id))
    }

    /// Save (create or update) a schedule rule strictly honoring `04#schedule`, `A46`–`A50`, `A53`:
    /// - Idempotent by `(space_id, request_id)` when `input.request_id` is supplied (`A50`/`A53`).
    /// - Normalizes legacy `"chief_instruction"` -> `"agent_instruction"`, resolving unique chief
    ///   when possible or setting `needs_target_rebind = true` (preserving instruction text!).
    /// - Preserves `existing.enabled`, `existing.last_run_status`, and `missed_sleep` summary on edit!
    pub fn save_schedule(&self, input: SaveScheduleRuleInput) -> AppResult<ScheduleRule> {
        let _ = parse_hhmm(&input.time)?;
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let now_ms = (now_epoch() * 1000.0) as i64;

        let req_id_clean = input
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Idempotent lookup by `(space_id, request_id)` on create (`A50`, `A53`)
        if input.id.is_none() {
            if let Some(ref req_id) = req_id_clean {
                if let Some(dup) = self
                    .db
                    .read_snapshot(|conn| store::find_schedule_by_request_in_tx(conn, &space, req_id))?
                {
                    return Ok(dup.rule);
                }
            }
        }

        let existing = if let Some(ref id) = input.id {
            self.db
                .read_snapshot(|conn| store::get_schedule_in_tx(conn, &space, id))?
        } else {
            None
        };

        let raw_kind = input.action_kind.trim();
        let canonical_kind = match raw_kind {
            "workflow" => "workflow".to_string(),
            "agent_instruction" | "chief_instruction" => "agent_instruction".to_string(),
            "create_task" => "create_task".to_string(),
            other => {
                return Err(AppError::validation(format!(
                    "Unsupported schedule action_kind `{other}`; expected workflow|agent_instruction|create_task"
                )))
            }
        };

        let workflow_name = if canonical_kind == "workflow" {
            if let Some(ref wf_id) = input.workflow_id {
                self.workflows
                    .list_workflows(Some(&space))
                    .ok()
                    .and_then(|list| list.into_iter().find(|w| &w.id == wf_id).map(|w| w.name))
                    .or(input.workflow_name.clone())
            } else {
                input.workflow_name.clone()
            }
        } else {
            None
        };

        // Resolve stable `agent_id` & `agent_name` for `agent_instruction` (`A46` / `04#schedule`)
        let (agent_id, agent_name, needs_target_rebind) = if canonical_kind == "agent_instruction" {
            let explicit_aid = input
                .agent_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| existing.as_ref().and_then(|e| e.rule.agent_id.clone()));

            if let Some(aid) = explicit_aid {
                let resolved_name = self.lookup_agent_name(&aid)?;
                if let Some(name) = resolved_name {
                    (Some(aid), Some(name), false)
                } else {
                    (Some(aid), input.agent_name.clone(), true)
                }
            } else if raw_kind == "chief_instruction" {
                // Legacy `chief_instruction` migration: map only if a unique chief agent exists;
                // otherwise preserve instruction text and flag `needs_target_rebind = true`!
                match self.resolve_unique_chief_agent()? {
                    Some((aid, name)) => (Some(aid), Some(name), false),
                    None => (None, input.agent_name.clone(), true),
                }
            } else {
                (None, input.agent_name.clone(), true)
            }
        } else {
            (None, None, false)
        };

        // Resolve real space-scoped project ID & name for `create_task` (`A48` / `04#schedule`)
        let (task_project_id, task_project_name) = if canonical_kind == "create_task" {
            let req_pid = input
                .task_project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| existing.as_ref().and_then(|e| e.rule.task_project_id.clone()));
            if let Some(pid) = req_pid {
                let ws_name = self.validate_workspace_in_space(&space, &pid)?;
                (Some(pid), Some(ws_name))
            } else {
                (None, input.task_project_name.clone())
            }
        } else {
            (None, None)
        };

        // Preserve `existing.enabled` on edit when `input.enabled` is omitted (`04#schedule`)!
        let enabled = match input.enabled {
            Some(v) => v,
            None => existing.as_ref().map(|e| e.rule.enabled).unwrap_or(true),
        };
        let timezone = input
            .timezone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| existing.as_ref().map(|e| e.rule.timezone.clone()))
            .unwrap_or_else(default_timezone);

        let preserved_status = existing
            .as_ref()
            .map(|e| e.rule.last_run_status.clone())
            .unwrap_or_else(|| "never".to_string());
        let preserved_missed_count = existing.as_ref().map(|e| e.rule.missed_count).unwrap_or(0);

        let mut rule = ScheduleRule {
            id: existing
                .as_ref()
                .map(|e| e.rule.id.clone())
                .unwrap_or_else(|| uid("sched")),
            space_id: space,
            enabled,
            cycle: input.cycle,
            weekdays: if input.weekdays.is_empty() {
                vec![5]
            } else {
                input.weekdays
            },
            day_of_month: input.day_of_month.clamp(1, 28),
            time: input.time.trim().to_string(),
            timezone,
            action_kind: canonical_kind,
            workflow_id: input.workflow_id,
            workflow_name,
            agent_id,
            agent_name,
            needs_target_rebind,
            instruction_text: input.instruction_text,
            task_title: input.task_title,
            task_project_id,
            task_project_name,
            task_assignee_id: input.task_assignee_id,
            initial_input_template: input.initial_input_template,
            delivery_note: if input.delivery_note.trim().is_empty() {
                "回传原对话与通知中心".to_string()
            } else {
                input.delivery_note
            },
            miss_policy: if input.miss_policy == "catch_up_once" {
                "catch_up_once".to_string()
            } else {
                "skip_and_notify".to_string()
            },
            last_run_status: preserved_status.clone(),
            last_run_label: String::new(),
            missed_count: preserved_missed_count,
            created_by: input
                .created_by
                .or_else(|| existing.as_ref().map(|e| e.rule.created_by.clone()))
                .unwrap_or_else(|| "manual".to_string()),
            updated_at: now_ms,
        };

        // Preserve `missed_sleep` summary label on edit instead of wiping it (`04#schedule`)!
        rule.last_run_label = if preserved_status == "missed_sleep" {
            existing
                .as_ref()
                .map(|e| e.rule.last_run_label.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("下次：{}", format_schedule_human_label(&rule)))
        } else if !rule.enabled {
            format!("已暂停 · 下次：{}", format_schedule_human_label(&rule))
        } else {
            format!("下次：{}", format_schedule_human_label(&rule))
        };

        let last_fired = existing.as_ref().and_then(|e| e.last_fired_key.clone());
        let latest_missed = existing.as_ref().and_then(|e| e.latest_missed_key.clone());
        let req_id_final = req_id_clean.or_else(|| existing.as_ref().and_then(|e| e.request_id.clone()));
        self.db.write_tx(|tx| {
            store::upsert_schedule_in_tx(
                tx,
                &rule,
                last_fired.as_deref(),
                latest_missed.as_deref(),
                req_id_final.as_deref(),
            )
        })?;
        Ok(rule)
    }

    pub fn toggle_schedule(
        &self,
        space_id: Option<&str>,
        schedule_id: &str,
        enabled: bool,
    ) -> AppResult<ScheduleRule> {
        let space = self.resolve_space_id(space_id)?;
        let now_ms = (now_epoch() * 1000.0) as i64;
        self.db.write_tx(|tx| {
            let mut row = store::get_schedule_in_tx(tx, &space, schedule_id)?.ok_or_else(|| {
                AppError::not_found(format!("Schedule `{schedule_id}` not found"))
            })?;
            row.rule.enabled = enabled;
            row.rule.last_run_status = if enabled {
                if row.rule.last_run_status == "paused" {
                    "ok".to_string()
                } else {
                    row.rule.last_run_status
                }
            } else {
                "paused".to_string()
            };
            row.rule.last_run_label = if enabled {
                format!("已启用 · 下次：{}", format_schedule_human_label(&row.rule))
            } else {
                "已暂停 · 手动暂停".to_string()
            };
            row.rule.updated_at = now_ms;
            store::upsert_schedule_in_tx(
                tx,
                &row.rule,
                row.last_fired_key.as_deref(),
                row.latest_missed_key.as_deref(),
                row.request_id.as_deref(),
            )?;
            Ok(row.rule)
        })
    }

    pub fn delete_schedule(&self, space_id: Option<&str>, schedule_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .write_tx(|tx| store::delete_schedule_in_tx(tx, &space, schedule_id))
    }

    /// Manually trigger or catch up a schedule rule immediately.
    /// - Regular test run (`is_catch_up == false`): uses a unique manual fire key.
    /// - Explicit missed-slot catch-up (`is_catch_up == true`): uses deterministic
    ///   `catchup:<latest_missed_key>` so concurrent/repeated catch-up clicks create AT MOST 1 run (`A269`)!
    pub fn trigger_once(
        &self,
        space_id: Option<&str>,
        schedule_id: &str,
        is_catch_up: bool,
    ) -> AppResult<TriggerOnceResult> {
        let space = self.resolve_space_id(space_id)?;
        let row = self
            .db
            .read_snapshot(|conn| store::get_schedule_in_tx(conn, &space, schedule_id))?
            .ok_or_else(|| AppError::not_found(format!("Schedule `{schedule_id}` not found")))?;

        let now_local = Local::now().naive_local();
        let (fire_key, slot_dt) = if is_catch_up {
            if let Some(ref latest_missed) = row.latest_missed_key {
                let dt = parse_fire_key(latest_missed).unwrap_or(now_local);
                (format!("catchup:{latest_missed}"), dt)
            } else {
                (
                    format!("catchup:{}", format_fire_key(now_local)),
                    now_local,
                )
            }
        } else {
            (
                format!("manual:{}:{}", format_fire_key(now_local), uid("m")),
                now_local,
            )
        };
        self.fire_row_for_key(&row, &fire_key, slot_dt, is_catch_up, !is_catch_up)
    }

    /// Reconcile any triggers left in `status = 'firing'` after an unexpected Core crash (`A48`).
    /// If the target `work_orders` row or `WorkflowRun` was already created before the crash,
    /// binds its ID and finalizes the trigger as `'fired'` WITHOUT creating a second duplicate!
    pub fn recover_incomplete_triggers(&self) -> AppResult<usize> {
        let pending = self
            .db
            .read_snapshot(|conn| store::list_incomplete_firing_triggers_in_tx(conn))?;
        let mut recovered = 0usize;
        for trig in pending {
            let Some(row) = self.db.read_snapshot(|conn| {
                store::get_schedule_in_tx(conn, &trig.space_id, &trig.schedule_id)
            })?
            else {
                continue;
            };
            let slot_dt = parse_fire_key(&trig.fire_key).unwrap_or_else(|| Local::now().naive_local());
            let now_ms = (now_epoch() * 1000.0) as i64;
            match row.rule.action_kind.as_str() {
                "create_task" => {
                    let idem_key = format!("sched_task:{}:{}", row.rule.id, trig.fire_key);
                    let existing_oid: Option<String> = self.db.read_snapshot(|conn| {
                        conn.query_row(
                            "SELECT id FROM work_orders
                             WHERE space_id = ?1 AND raw_input = ?2
                             ORDER BY created_at ASC LIMIT 1",
                            params![row.rule.space_id, idem_key],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(AppError::from)
                    })?;
                    let (order_id, err) = if let Some(oid) = existing_oid {
                        (Some(oid), None)
                    } else {
                        // Task was NOT yet created before crash -> create once cleanly now!
                        match self.execute_create_task_action(&row.rule, &trig.fire_key, slot_dt) {
                            Ok(out) => (Some(out.order_id), None),
                            Err(e) => (None, Some(e.to_string())),
                        }
                    };
                    let status = if err.is_some() { "failed" } else { "fired" };
                    let last_status = if err.is_some() { "failed" } else { "ok" };
                    let label = format!(
                        "已恢复完成 · 下次：{}",
                        format_schedule_human_label(&row.rule)
                    );
                    self.db.write_tx(|tx| {
                        store::finalize_trigger_slot_in_tx(
                            tx,
                            &trig.trigger_id,
                            &row.rule.id,
                            status,
                            None,
                            order_id.as_deref(),
                            None,
                            None,
                            err.as_deref(),
                            last_status,
                            &label,
                            0,
                            None,
                            now_ms,
                        )
                    })?;
                    recovered += 1;
                }
                "workflow" => {
                    let req_id = format!("sched:{}:{}", row.rule.id, trig.fire_key);
                    let wf_id = row.rule.workflow_id.as_deref().unwrap_or("");
                    let existing_run = self.db.read_snapshot(|conn| {
                        crate::execution::store::find_run_by_request_in_tx(
                            conn,
                            &row.rule.space_id,
                            "workflow",
                            wf_id,
                            &req_id,
                        )
                    })?;
                    let run_id = if let Some(rid) = existing_run {
                        Some(rid)
                    } else if !wf_id.is_empty() {
                        self.workflows
                            .start_workflow_run(
                                StartWorkflowRunInput {
                                    space_id: Some(row.rule.space_id.clone()),
                                    workflow_id: wf_id.to_string(),
                                    trigger_label: Some(format!("定时恢复 ({})", trig.fire_key)),
                                    initial_input: trig.period_input.clone(),
                                    request_id: Some(req_id),
                                    ..Default::default()
                                },
                                1,
                            )
                            .ok()
                            .map(|r| r.id)
                    } else {
                        None
                    };
                    let label = format!(
                        "已恢复完成 · 下次：{}",
                        format_schedule_human_label(&row.rule)
                    );
                    self.db.write_tx(|tx| {
                        store::finalize_trigger_slot_in_tx(
                            tx,
                            &trig.trigger_id,
                            &row.rule.id,
                            if run_id.is_some() { "fired" } else { "failed" },
                            run_id.as_deref(),
                            None,
                            None,
                            None,
                            None,
                            if run_id.is_some() { "ok" } else { "failed" },
                            &label,
                            0,
                            None,
                            now_ms,
                        )
                    })?;
                    recovered += 1;
                }
                _ => {}
            }
        }
        Ok(recovered)
    }

    /// Evaluate all enabled schedules against `now_local` and fire due slots idempotently.
    /// Consolidates multi-period offline misses into ONE summary notification (`A269`) and
    /// guarantees `catch_up_once` fires AT MOST the single most recent missed slot!
    pub fn tick_due_schedules_at(&self, now_local: NaiveDateTime) -> AppResult<usize> {
        let _ = self.recover_incomplete_triggers();
        let rows = self
            .db
            .read_snapshot(|conn| store::list_all_enabled_schedules_in_tx(conn))?;
        let mut fired_count = 0usize;

        for row in rows {
            let decision =
                evaluate_schedule_due_batch(&row.rule, now_local, row.last_fired_key.as_deref())?;
            match decision {
                DueBatchDecision::NotDue => {}
                DueBatchDecision::FireNow {
                    fire_key,
                    slot_dt,
                    earlier_missed_keys,
                } => {
                    if !earlier_missed_keys.is_empty() {
                        self.record_superseded_or_missed_slots(
                            &row.rule,
                            &earlier_missed_keys,
                            "missed_sleep",
                        )?;
                    }
                    let res = self.fire_row_for_key(&row, &fire_key, slot_dt, false, false)?;
                    if res.workflow_run_id.is_some()
                        || res.target_order_id.is_some()
                        || res.target_turn_id.is_some()
                    {
                        fired_count += 1;
                    }
                }
                DueBatchDecision::CatchUpLatest {
                    latest_key,
                    latest_slot_dt,
                    skipped_older_keys,
                } => {
                    if !skipped_older_keys.is_empty() {
                        self.record_superseded_or_missed_slots(
                            &row.rule,
                            &skipped_older_keys,
                            "skipped_superseded",
                        )?;
                    }
                    let res =
                        self.fire_row_for_key(&row, &latest_key, latest_slot_dt, true, false)?;
                    if res.workflow_run_id.is_some()
                        || res.target_order_id.is_some()
                        || res.target_turn_id.is_some()
                    {
                        fired_count += 1;
                    }
                }
                DueBatchDecision::MissedSleepSummary {
                    missed_keys,
                    latest_key,
                } => {
                    self.record_consolidated_missed_summary(&row.rule, &missed_keys, &latest_key)?;
                }
            }
        }
        Ok(fired_count)
    }

    fn record_superseded_or_missed_slots(
        &self,
        rule: &ScheduleRule,
        keys: &[String],
        status: &str,
    ) -> AppResult<()> {
        let now = now_epoch();
        self.db.write_tx(|tx| {
            for fk in keys {
                let _ = store::try_claim_trigger_slot_in_tx(
                    tx,
                    &rule.id,
                    &rule.space_id,
                    fk,
                    status,
                    None,
                    now,
                )?;
            }
            Ok(())
        })
    }

    fn record_consolidated_missed_summary(
        &self,
        rule: &ScheduleRule,
        missed_keys: &[String],
        latest_key: &str,
    ) -> AppResult<()> {
        let now = now_epoch();
        let now_ms = (now * 1000.0) as i64;
        let missed_count = missed_keys.len().max(1) as u32;
        let label = if missed_count > 1 {
            format!(
                "离线错过 {} 期（最近 {}）· 下次：{}",
                missed_count,
                latest_key,
                format_schedule_human_label(rule)
            )
        } else {
            format!(
                "休眠错过 {} · 下次：{}",
                latest_key,
                format_schedule_human_label(rule)
            )
        };
        let summary_key = format!("missed:{latest_key}");
        self.db.write_tx(|tx| {
            let mut last_trig_id = None;
            for fk in missed_keys {
                if let Some(tid) = store::try_claim_trigger_slot_in_tx(
                    tx,
                    &rule.id,
                    &rule.space_id,
                    fk,
                    "missed_sleep",
                    None,
                    now,
                )? {
                    last_trig_id = Some(tid);
                }
            }
            if let Some(tid) = last_trig_id {
                store::finalize_trigger_slot_in_tx(
                    tx,
                    &tid,
                    &rule.id,
                    "missed_sleep",
                    None,
                    None,
                    None,
                    None,
                    None,
                    "missed_sleep",
                    &label,
                    missed_count,
                    Some(latest_key),
                    now_ms,
                )?;
            }
            // Emit EXACTLY ONE consolidated notification keyed by `(schedule_id, summary_key)` (`A269`)!
            let _ = store::insert_notification_once_in_tx(
                tx,
                &ScheduleNotificationRecord {
                    notification_id: uid("snotif"),
                    space_id: rule.space_id.clone(),
                    schedule_id: rule.id.clone(),
                    summary_key: summary_key.clone(),
                    kind: "missed_summary".to_string(),
                    missed_count,
                    missed_fire_keys: missed_keys.to_vec(),
                    latest_fire_key: latest_key.to_string(),
                    target_destination: rule.delivery_note.clone(),
                    message: label.clone(),
                    created_at: now,
                },
            )?;
            Ok(())
        })
    }

    /// Start the periodic local cron ticker (15s cadence), running inside `one-daemon` & desktop Core.
    pub fn start_background_ticker(&self, shutdown: CancellationToken) {
        let svc = self.clone();
        spawn_bg(async move {
            svc.run_background_ticker_loop(shutdown).await;
        });
    }

    /// Start the periodic local cron ticker inside `tracker` for deterministic `CoreRuntime` shutdown.
    pub fn start_background_ticker_tracked(
        &self,
        shutdown: CancellationToken,
        tracker: &tokio_util::task::TaskTracker,
    ) {
        let svc = self.clone();
        tracker.spawn(async move {
            svc.run_background_ticker_loop(shutdown).await;
        });
    }

    async fn run_background_ticker_loop(self, shutdown: CancellationToken) {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let now_local = Local::now().naive_local();
                    let s = self.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(err) = s.tick_due_schedules_at(now_local) {
                            tracing::warn!("[triggers] schedule tick failed: {}", err);
                        }
                    }).await;
                }
            }
        }
    }

    fn fire_row_for_key(
        &self,
        row: &StoredScheduleRow,
        fire_key: &str,
        slot_dt: NaiveDateTime,
        is_catch_up: bool,
        is_manual: bool,
    ) -> AppResult<TriggerOnceResult> {
        let now = now_epoch();
        let now_ms = (now * 1000.0) as i64;
        let period_window = compute_period_window(&row.rule, slot_dt);
        let period_input = match row
            .rule
            .initial_input_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(tpl) => format!("{tpl} ({period_window})"),
            None => period_window.clone(),
        };

        let claimed = self.db.write_tx(|tx| {
            store::try_claim_trigger_slot_in_tx(
                tx,
                &row.rule.id,
                &row.rule.space_id,
                fire_key,
                "firing",
                Some(&period_input),
                now,
            )
        })?;

        let Some(trigger_id) = claimed else {
            // Slot already claimed -> return existing target IDs idempotently (`A47` / `A269`)!
            let existing_trig = self
                .db
                .read_snapshot(|conn| store::get_trigger_by_key_in_tx(conn, &row.rule.id, fire_key))?;
            return Ok(TriggerOnceResult {
                schedule: row.rule.clone(),
                workflow_run_id: existing_trig.as_ref().and_then(|t| t.target_run_id.clone()),
                target_order_id: existing_trig.as_ref().and_then(|t| t.target_order_id.clone()),
                target_turn_id: existing_trig.as_ref().and_then(|t| t.target_turn_id.clone()),
                reply_summary: existing_trig.as_ref().and_then(|t| t.reply_summary.clone()),
                message: "Already fired for this schedule slot".to_string(),
            });
        };

        let trigger_label = if is_manual {
            "手动试跑".to_string()
        } else if is_catch_up {
            format!("唤醒补跑 ({fire_key})")
        } else {
            format!("定时触发 ({fire_key})")
        };

        let mut run_id: Option<String> = None;
        let mut order_id: Option<String> = None;
        let mut turn_id: Option<String> = None;
        let mut reply_summary: Option<String> = None;
        let mut error_msg: Option<String> = None;
        let msg: String;

        match row.rule.action_kind.as_str() {
            "workflow" => {
                if let Some(ref wf_id) = row.rule.workflow_id {
                    let req_id = format!("sched:{}:{fire_key}", row.rule.id);
                    match self.workflows.start_workflow_run(
                        StartWorkflowRunInput {
                            space_id: Some(row.rule.space_id.clone()),
                            workflow_id: wf_id.clone(),
                            trigger_label: Some(trigger_label),
                            partial: None,
                            initial_input: Some(period_input.clone()),
                            request_id: Some(req_id),
                            ..Default::default()
                        },
                        1,
                    ) {
                        Ok(run) => {
                            run_id = Some(run.id.clone());
                            msg = format!("Started workflow run #{}", run.run_number);
                        }
                        Err(err) => {
                            error_msg = Some(err.to_string());
                            msg = err.to_string();
                        }
                    }
                } else {
                    error_msg = Some("Schedule missing workflow_id".to_string());
                    msg = "Schedule missing workflow_id".to_string();
                }
            }
            "agent_instruction" | "chief_instruction" => {
                match self.execute_agent_instruction_action(&row.rule, fire_key, &period_input) {
                    Ok(out) => {
                        turn_id = Some(out.turn_id.clone());
                        reply_summary = Some(out.reply_summary.clone());
                        msg = format!("Dispatched scheduled agent turn `{}`", out.turn_id);
                    }
                    Err(err) => {
                        error_msg = Some(err.to_string());
                        msg = err.to_string();
                    }
                }
            }
            "create_task" => {
                match self.execute_create_task_action(&row.rule, fire_key, slot_dt) {
                    Ok(out) => {
                        order_id = Some(out.order_id.clone());
                        run_id = out.run_id.clone();
                        msg = format!("Created scheduled task `{}`", out.order_id);
                    }
                    Err(err) => {
                        error_msg = Some(err.to_string());
                        msg = err.to_string();
                    }
                }
            }
            other => {
                error_msg = Some(format!("Unsupported action_kind `{other}`"));
                msg = format!("Unsupported action_kind `{other}`");
            }
        }

        let next_hint = format_schedule_human_label(&row.rule);
        let status_label = if error_msg.is_some() {
            format!("触发失败 · 下次：{next_hint}")
        } else if is_catch_up {
            format!("刚刚已补跑成功 · 下次：{next_hint}")
        } else {
            format!("刚刚已自动触发 · 下次：{next_hint}")
        };
        let last_run_status = if error_msg.is_some() { "failed" } else { "ok" };
        let trigger_status = if error_msg.is_some() { "failed" } else { "fired" };

        self.db.write_tx(|tx| {
            store::finalize_trigger_slot_in_tx(
                tx,
                &trigger_id,
                &row.rule.id,
                trigger_status,
                run_id.as_deref(),
                order_id.as_deref(),
                turn_id.as_deref(),
                reply_summary.as_deref(),
                error_msg.as_deref(),
                last_run_status,
                &status_label,
                0,
                None,
                now_ms,
            )?;
            // Record space-bound notification so switching active UI space preserves original destination (`A275`)
            let _ = store::insert_notification_once_in_tx(
                tx,
                &ScheduleNotificationRecord {
                    notification_id: uid("snotif"),
                    space_id: row.rule.space_id.clone(),
                    schedule_id: row.rule.id.clone(),
                    summary_key: format!("fire:{fire_key}"),
                    kind: if error_msg.is_some() {
                        "failed".to_string()
                    } else {
                        "fired".to_string()
                    },
                    missed_count: 0,
                    missed_fire_keys: Vec::new(),
                    latest_fire_key: fire_key.to_string(),
                    target_destination: row.rule.delivery_note.clone(),
                    message: msg.clone(),
                    created_at: now,
                },
            )?;
            Ok(())
        })?;

        let updated_rule = self
            .db
            .read_snapshot(|conn| store::get_schedule_in_tx(conn, &row.rule.space_id, &row.rule.id))?
            .map(|r| r.rule)
            .unwrap_or_else(|| row.rule.clone());

        Ok(TriggerOnceResult {
            schedule: updated_rule,
            workflow_run_id: run_id,
            target_order_id: order_id,
            target_turn_id: turn_id,
            reply_summary,
            message: msg,
        })
    }

    /// Execute `agent_instruction` (`A46`): validates live Agent existence (rejects deleted agents
    /// cleanly!), dispatches via [`ScheduleDispatchPort`] when wired or records a deterministic
    /// direct Agent turn — creating **ZERO** `work_orders` rows!
    fn execute_agent_instruction_action(
        &self,
        rule: &ScheduleRule,
        fire_key: &str,
        period_input: &str,
    ) -> AppResult<ScheduledAgentInstructionOutcome> {
        let Some(ref agent_id) = rule.agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        else {
            return Err(AppError::validation("schedule.agent_target_missing"));
        };
        let Some(live_name) = self.lookup_agent_name(agent_id)? else {
            return Err(AppError::not_found(format!(
                "schedule.agent_not_found:Target agent `{agent_id}` was deleted or is unavailable"
            )));
        };
        let instruction = rule
            .instruction_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::validation("schedule.empty_instruction_text"))?
            .to_string();

        let req = ScheduledAgentInstructionRequest {
            space_id: rule.space_id.clone(),
            schedule_id: rule.id.clone(),
            fire_key: fire_key.to_string(),
            agent_id: agent_id.to_string(),
            agent_name: live_name.clone(),
            instruction: instruction.clone(),
            period_input: period_input.to_string(),
            delivery_note: rule.delivery_note.clone(),
        };
        if let Some(ref disp) = self.dispatcher {
            return disp.dispatch_agent_instruction(req);
        }

        // Default local turn outcome when no external live CLI harness dispatcher is injected
        Ok(ScheduledAgentInstructionOutcome {
            turn_id: uid("sturn"),
            reply_summary: format!("[{live_name}] 已受理定时指令：{instruction}（{period_input}）"),
        })
    }

    /// Execute `create_task` (`A48`): validates workspace belongs strictly to `rule.space_id`,
    /// deduplicates by `sched_task:{schedule_id}:{fire_key}` so mid-flight crashes recover with
    /// EXACTLY ONE `work_orders` row, and dispatches through [`ScheduleDispatchPort`] or SQLite.
    fn execute_create_task_action(
        &self,
        rule: &ScheduleRule,
        fire_key: &str,
        slot_dt: NaiveDateTime,
    ) -> AppResult<ScheduledCreateTaskOutcome> {
        let title_base = rule
            .task_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::validation("schedule.empty_task_title"))?;
        let period_window = compute_period_window(rule, slot_dt);
        let dated_title = format!("{title_base} ({})", slot_dt.format("%Y-%m-%d"));
        let idem_key = format!("sched_task:{}:{fire_key}", rule.id);

        // Idempotency check BEFORE creation (`A48` crash-safe recovery!)
        if let Some(existing_oid) = self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT id FROM work_orders
                 WHERE space_id = ?1 AND raw_input = ?2
                 ORDER BY created_at ASC LIMIT 1",
                params![rule.space_id, idem_key],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(AppError::from)
        })? {
            return Ok(ScheduledCreateTaskOutcome {
                order_id: existing_oid,
                run_id: None,
            });
        }

        let (project_id, project_name) = if let Some(ref pid) = rule
            .task_project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let name = self.validate_workspace_in_space(&rule.space_id, pid)?;
            (pid.to_string(), name)
        } else {
            (
                String::new(),
                rule.task_project_name
                    .clone()
                    .unwrap_or_else(|| "默认项目".to_string()),
            )
        };

        let req = ScheduledCreateTaskRequest {
            space_id: rule.space_id.clone(),
            schedule_id: rule.id.clone(),
            fire_key: fire_key.to_string(),
            idempotency_key: idem_key.clone(),
            title: dated_title.clone(),
            brief: format!(
                "{title_base}（周期范围：{period_window}，目标项目：{project_name}）"
            ),
            project_id: project_id.clone(),
            project_name: project_name.clone(),
            assignee_agent_id: rule.task_assignee_id.clone(),
            period_input: period_window,
        };
        if let Some(ref disp) = self.dispatcher {
            return disp.dispatch_create_task(req);
        }

        let new_order_id = uid("ord_sched");
        let now = now_epoch();
        let assignee = rule.task_assignee_id.clone().unwrap_or_default();
        self.db.write_tx(|tx| {
            // Double-check inside write_tx to prevent concurrent duplicate task creation!
            let dup: Option<String> = tx
                .query_row(
                    "SELECT id FROM work_orders
                     WHERE space_id = ?1 AND raw_input = ?2
                     ORDER BY created_at ASC LIMIT 1",
                    params![rule.space_id, idem_key],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(existing_id) = dup {
                return Ok(ScheduledCreateTaskOutcome {
                    order_id: existing_id,
                    run_id: None,
                });
            }
            tx.execute(
                "INSERT INTO work_orders (
                    id, space_id, title, brief, root_workspace_id, source_room_id,
                    status, parent_agent_id, parent_order_id, raw_input,
                    created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, '', 'pending_approval', ?6, '', ?7, ?8, ?8)",
                params![
                    new_order_id,
                    rule.space_id,
                    req.title,
                    req.brief,
                    project_id,
                    assignee,
                    idem_key,
                    now,
                ],
            )?;
            Ok(ScheduledCreateTaskOutcome {
                order_id: new_order_id.clone(),
                run_id: None,
            })
        })
    }

    fn lookup_agent_name(&self, agent_id: &str) -> AppResult<Option<String>> {
        self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT name FROM agents WHERE id = ?1 AND ephemeral_order_id = ''",
                params![agent_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(AppError::from)
        })
    }

    fn resolve_unique_chief_agent(&self) -> AppResult<Option<(String, String)>> {
        self.db.read_snapshot(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name FROM agents
                 WHERE ephemeral_order_id = ''
                   AND (LOWER(title) LIKE '%主管%' OR LOWER(title) LIKE '%chief%'
                        OR LOWER(title) LIKE '%秘书%' OR LOWER(name) LIKE '%秘书%')
                 ORDER BY created_at ASC",
            )?;
            let matches: Vec<(String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            if matches.len() == 1 {
                Ok(matches.into_iter().next())
            } else {
                Ok(None)
            }
        })
    }

    fn validate_workspace_in_space(&self, space_id: &str, workspace_id: &str) -> AppResult<String> {
        let name_opt: Option<String> = self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT name FROM workspaces WHERE id = ?1 AND space_id = ?2",
                params![workspace_id, space_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(AppError::from)
        })?;
        if let Some(name) = name_opt {
            return Ok(name);
        }
        let exists_elsewhere: bool = self.db.read_snapshot(|conn| {
            let cnt: i64 = conn.query_row(
                "SELECT COUNT(1) FROM workspaces WHERE id = ?1",
                params![workspace_id],
                |r| r.get(0),
            )?;
            Ok(cnt > 0)
        })?;
        if exists_elsewhere {
            Err(AppError::forbidden(format!(
                "schedule.cross_space_project_forbidden:Workspace `{workspace_id}` does not belong to space `{space_id}`"
            )))
        } else {
            Err(AppError::not_found(format!(
                "schedule.project_not_found:Workspace `{workspace_id}` not found in space `{space_id}`"
            )))
        }
    }
}
