use std::time::Duration;

use chrono::{Local, NaiveDateTime};
use tokio_util::sync::CancellationToken;

use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::runtime::spawn_bg;
use crate::shared::time::now_epoch;
use crate::triggers::cron::{
    evaluate_schedule_due, format_fire_key, format_schedule_human_label, parse_hhmm, DueDecision,
};
use crate::triggers::model::{SaveScheduleRuleInput, ScheduleRule, TriggerOnceResult};
use crate::triggers::store::{self, StoredScheduleRow};
use crate::workflows::{StartWorkflowRunInput, WorkflowService};

#[derive(Clone)]
pub struct TriggerService {
    db: Database,
    workflows: WorkflowService,
}

impl TriggerService {
    pub fn new(db: Database, workflows: WorkflowService) -> Self {
        Self { db, workflows }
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

    pub fn save_schedule(&self, input: SaveScheduleRuleInput) -> AppResult<ScheduleRule> {
        let _ = parse_hhmm(&input.time)?;
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let now_ms = (now_epoch() * 1000.0) as i64;

        let existing = if let Some(ref id) = input.id {
            self.db
                .read_snapshot(|conn| store::get_schedule_in_tx(conn, &space, id))?
        } else {
            None
        };

        let workflow_name = if input.action_kind == "workflow" {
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

        let mut rule = ScheduleRule {
            id: existing
                .as_ref()
                .map(|e| e.rule.id.clone())
                .unwrap_or_else(|| uid("sched")),
            space_id: space,
            enabled: input.enabled,
            cycle: input.cycle,
            weekdays: if input.weekdays.is_empty() {
                vec![5]
            } else {
                input.weekdays
            },
            day_of_month: input.day_of_month.clamp(1, 28),
            time: input.time.trim().to_string(),
            action_kind: input.action_kind,
            workflow_id: input.workflow_id,
            workflow_name,
            instruction_text: input.instruction_text,
            task_title: input.task_title,
            task_project_name: input.task_project_name,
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
            last_run_status: existing
                .as_ref()
                .map(|e| e.rule.last_run_status.clone())
                .unwrap_or_else(|| "never".to_string()),
            last_run_label: String::new(),
            created_by: input
                .created_by
                .or_else(|| existing.as_ref().map(|e| e.rule.created_by.clone()))
                .unwrap_or_else(|| "manual".to_string()),
            updated_at: now_ms,
        };
        rule.last_run_label = if rule.enabled {
            format!("下次：{}", format_schedule_human_label(&rule))
        } else {
            "已暂停".to_string()
        };

        let last_fired = existing.as_ref().and_then(|e| e.last_fired_key.clone());
        self.db
            .write_tx(|tx| store::upsert_schedule_in_tx(tx, &rule, last_fired.as_deref()))?;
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
            store::upsert_schedule_in_tx(tx, &row.rule, row.last_fired_key.as_deref())?;
            Ok(row.rule)
        })
    }

    pub fn delete_schedule(&self, space_id: Option<&str>, schedule_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .write_tx(|tx| store::delete_schedule_in_tx(tx, &space, schedule_id))
    }

    /// Manually trigger or catch up a schedule rule immediately (uses a unique manual fire key).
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

        let fire_key = format!(
            "manual:{}:{}",
            format_fire_key(Local::now().naive_local()),
            uid("m")
        );
        self.fire_row_for_key(&row, &fire_key, is_catch_up, true)
    }

    /// Evaluate all enabled schedules against `now_local` and fire due slots idempotently.
    /// Safe to call repeatedly from Core background ticks or tests (deduped via `UNIQUE(schedule_id, fire_key)`).
    pub fn tick_due_schedules_at(&self, now_local: NaiveDateTime) -> AppResult<usize> {
        let rows = self
            .db
            .read_snapshot(|conn| store::list_all_enabled_schedules_in_tx(conn))?;
        let mut fired_count = 0usize;

        for row in rows {
            let decision =
                evaluate_schedule_due(&row.rule, now_local, row.last_fired_key.as_deref())?;
            match decision {
                DueDecision::NotDue => {}
                DueDecision::FireNow { fire_key } => {
                    if self.fire_row_for_key(&row, &fire_key, false, false)?.workflow_run_id.is_some()
                        || row.rule.action_kind != "workflow"
                    {
                        fired_count += 1;
                    }
                }
                DueDecision::CatchUp { fire_key } => {
                    if self.fire_row_for_key(&row, &fire_key, true, false)?.workflow_run_id.is_some()
                        || row.rule.action_kind != "workflow"
                    {
                        fired_count += 1;
                    }
                }
                DueDecision::MarkMissedSleep { fire_key } => {
                    let now = now_epoch();
                    let now_ms = (now * 1000.0) as i64;
                    let label = format!(
                        "休眠错过 {} · 下次：{}",
                        fire_key,
                        format_schedule_human_label(&row.rule)
                    );
                    let _ = self.db.write_tx(|tx| {
                        if let Some(trig_id) = store::try_claim_trigger_slot_in_tx(
                            tx,
                            &row.rule.id,
                            &row.rule.space_id,
                            &fire_key,
                            "missed_sleep",
                            now,
                        )? {
                            store::finalize_trigger_slot_in_tx(
                                tx,
                                &trig_id,
                                &row.rule.id,
                                "missed_sleep",
                                None,
                                None,
                                "missed_sleep",
                                &label,
                                now_ms,
                            )?;
                        }
                        Ok(())
                    });
                }
            }
        }
        Ok(fired_count)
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
        is_catch_up: bool,
        is_manual: bool,
    ) -> AppResult<TriggerOnceResult> {
        let now = now_epoch();
        let now_ms = (now * 1000.0) as i64;
        let claimed = self.db.write_tx(|tx| {
            store::try_claim_trigger_slot_in_tx(
                tx,
                &row.rule.id,
                &row.rule.space_id,
                fire_key,
                "firing",
                now,
            )
        })?;

        let Some(trigger_id) = claimed else {
            return Ok(TriggerOnceResult {
                schedule: row.rule.clone(),
                workflow_run_id: None,
                message: "Already fired for this schedule slot".to_string(),
            });
        };

        let trigger_label = if is_manual {
            if is_catch_up {
                "手动补跑".to_string()
            } else {
                "手动试跑".to_string()
            }
        } else if is_catch_up {
            format!("唤醒补跑 ({fire_key})")
        } else {
            format!("定时触发 ({fire_key})")
        };

        let (run_id, error_msg, msg) = match row.rule.action_kind.as_str() {
            "workflow" => {
                if let Some(ref wf_id) = row.rule.workflow_id {
                    match self.workflows.start_workflow_run(
                        StartWorkflowRunInput {
                            space_id: Some(row.rule.space_id.clone()),
                            workflow_id: wf_id.clone(),
                            trigger_label: Some(trigger_label),
                            partial: None,
                            initial_input: None,
                            ..Default::default()
                        },
                        1,
                    ) {
                        Ok(run) => (
                            Some(run.id.clone()),
                            None,
                            format!("Started workflow run #{}", run.run_number),
                        ),
                        Err(err) => (None, Some(err.to_string()), err.to_string()),
                    }
                } else {
                    (
                        None,
                        Some("Schedule missing workflow_id".to_string()),
                        "Schedule missing workflow_id".to_string(),
                    )
                }
            }
            _ => (
                None,
                None,
                format!("Scheduled action `{}` recorded ({fire_key})", row.rule.action_kind),
            ),
        };

        let next_hint = format_schedule_human_label(&row.rule);
        let status_label = if error_msg.is_some() {
            format!("触发失败 · 下次：{next_hint}")
        } else if is_catch_up {
            format!("刚刚已补跑成功 · 下次：{next_hint}")
        } else {
            format!("刚刚已自动触发 · 下次：{next_hint}")
        };
        let last_run_status = if error_msg.is_some() { "missed_sleep" } else { "ok" };
        let trigger_status = if error_msg.is_some() { "failed" } else { "fired" };

        self.db.write_tx(|tx| {
            store::finalize_trigger_slot_in_tx(
                tx,
                &trigger_id,
                &row.rule.id,
                trigger_status,
                run_id.as_deref(),
                error_msg.as_deref(),
                last_run_status,
                &status_label,
                now_ms,
            )
        })?;

        let updated_rule = self
            .db
            .read_snapshot(|conn| store::get_schedule_in_tx(conn, &row.rule.space_id, &row.rule.id))?
            .map(|r| r.rule)
            .unwrap_or_else(|| row.rule.clone());

        Ok(TriggerOnceResult {
            schedule: updated_rule,
            workflow_run_id: run_id,
            message: msg,
        })
    }
}
