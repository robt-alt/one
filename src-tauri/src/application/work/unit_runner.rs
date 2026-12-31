use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::application::work::prompt_builder::{
    build_parent_synthesize_prompt, build_produce_prompt, build_review_prompt,
};
use crate::domain::activity::{
    compact_steps_for_storage, now_epoch_ms, strip_shell_wrapper, upsert_execution_step,
    ExecutionStep, StepKind, StepStatus, MAX_LIVE_EXECUTION_STEPS,
};
use crate::domain::orchestration::directives::strip_self_directives;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::project_doc::ProjectDoc;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::room::Room;
use crate::domain::usage::{SessionUsage, TurnUsage};
use crate::domain::work::decider::effective_cli_sandbox_mode_for_unit;
use crate::domain::work::{
    IsolationMode, WorkOrder, WorkStage, WorkStageKind, WorkUnit, WorkUnitStatus,
};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::{McpReviewVerdict, McpTurnScope, OnePlatformMcpServer};
use crate::infra::providers::output_parser::has_explicit_write_denial;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::{
    run_provider_turn_controlled, DEFAULT_TIMEOUT_SECS, NO_TIMEOUT_SECS,
};
use crate::infra::providers::registry::adapter_capabilities;
use crate::infra::providers::session_cleanup::cleanup_ephemeral_provider_session;
use crate::infra::providers::{LocalProviderContext, StreamCallback};
use crate::infra::sqlite::{
    agent_repo::AgentRepo, project_doc_repo::ProjectDocRepo, room_repo::RoomRepo,
    settings_repo::SettingsRepo, work_repo::WorkRepo, workspace_repo::WorkspaceRepo, Database,
};
use crate::infra::work::auto_env::{hydrate_sandbox_env, infer_auto_verify_command};
use crate::infra::work::driver::{CapturedArtifact, SandboxHandle};
use crate::infra::work::registry::{detect_best_driver, find_driver};
use crate::infra::work::verifier::{run_shell_command_with_cancel, DEFAULT_VERIFY_TIMEOUT_SECS};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::{default_workspace_dir, AppPaths};

fn truncate_utf8_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    trimmed.chars().take(max_chars).collect()
}

#[allow(clippy::too_many_arguments)]
fn persist_unit_turn_telemetry(
    work_repo: &WorkRepo,
    unit: &mut WorkUnit,
    provider: &str,
    turn_usage: Option<&TurnUsage>,
    wall_ms: u64,
    prompt_text: &str,
    output_text: &str,
    thinking_text: &str,
) {
    let existing_session: Option<SessionUsage> = unit
        .sandbox_meta
        .get("usage")
        .and_then(|v| serde_json::from_value::<TurnUsage>(v.clone()).ok())
        .and_then(|prev| prev.session);

    let mut effective_usage = turn_usage.cloned().unwrap_or_else(|| TurnUsage {
        provider: provider.to_string(),
        calls: 1,
        duration_ms: wall_ms,
        ..Default::default()
    });
    if effective_usage.provider.trim().is_empty() {
        effective_usage.provider = provider.to_string();
    }
    if effective_usage.duration_ms == 0 && wall_ms > 0 {
        effective_usage.duration_ms = wall_ms;
    }

    let now_ts = (now_epoch_ms() as f64) / 1000.0;
    let mut acc_session = existing_session.unwrap_or_default();
    acc_session.merge_turn(&effective_usage, now_ts);
    if !acc_session.is_empty() {
        effective_usage.session = Some(acc_session);
    }

    if let Ok(val) = serde_json::to_value(&effective_usage) {
        unit.sandbox_meta.insert("usage".to_string(), val);
    }
    unit.sandbox_meta
        .insert("usage_checked".to_string(), serde_json::Value::Bool(true));

    if !prompt_text.trim().is_empty() {
        unit.sandbox_meta.insert(
            "io_input_chars".to_string(),
            serde_json::json!(prompt_text.chars().count() as u64),
        );
        unit.sandbox_meta.insert(
            "io_input_preview".to_string(),
            serde_json::Value::String(truncate_utf8_chars(prompt_text, 12_000)),
        );
    }
    if !output_text.trim().is_empty() {
        unit.sandbox_meta.insert(
            "io_output_chars".to_string(),
            serde_json::json!(output_text.chars().count() as u64),
        );
        unit.sandbox_meta.insert(
            "io_output_preview".to_string(),
            serde_json::Value::String(truncate_utf8_chars(output_text, 12_000)),
        );
    }
    if !thinking_text.trim().is_empty() {
        unit.sandbox_meta.insert(
            "io_thinking_preview".to_string(),
            serde_json::Value::String(truncate_utf8_chars(thinking_text, 6_000)),
        );
    }

    let _ = work_repo.update_unit_sandbox_meta(&unit.id, &unit.sandbox_meta);
}

const MAX_AUTO_VERIFY_RETRIES: i32 = 2;

pub struct UnitRunOutcome {
    pub unit_id: String,
    pub succeeded: bool,
    pub reply_text: String,
    pub summary: String,
    pub error: String,
    pub review_verdict: Option<McpReviewVerdict>,
}

impl UnitRunOutcome {
    fn failed(unit_id: String, reply_text: String, summary: String, error: String) -> Self {
        Self {
            unit_id,
            succeeded: false,
            reply_text,
            summary,
            error,
            review_verdict: None,
        }
    }
}

fn build_sandbox_room(unit: &WorkUnit, effective_cwd: &str) -> Room {
    Room {
        id: format!("work_{}", unit.id),
        name: unit.title.clone(),
        kind: "group".to_string(),
        chat_mode: "group".to_string(),
        cwd: effective_cwd.to_string(),
        space_id: String::new(),
        workspace_id: unit.workspace_id.clone(),
        auto_relay: false,
        max_hops: 1,
        pinned: false,
        blackboard: String::new(),
        active_goal: String::new(),
        active_goal_since_msg_id: 0,
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: false,
        admin_agent_id: String::new(),
        admin_provider: String::new(),
        admin_model: String::new(),
        admin_effort: String::new(),
        source_kind: String::new(),
        source_session_id: String::new(),
        last_read_msg_id: 0,
        unread_count: 0,
        dissolved_at: None,
        parent_room_id: String::new(),
        parent_msg_id: None,
        huddle_role_key: String::new(),
        huddle_lead_agent_id: String::new(),
        huddle_status: String::new(),
        huddle_context_scope: Default::default(),
        paused: false,
        message_count: 0,
        created_at: unit.created_at,
        updated_at: unit.updated_at,
        members: Vec::new(),
        admin_agent: None,
        last_message: None,
    }
}

pub fn sandbox_handle_from_unit(unit: &WorkUnit, order: &WorkOrder) -> SandboxHandle {
    SandboxHandle {
        unit_id: unit.id.clone(),
        driver_id: unit.driver_id.clone(),
        target_cwd: PathBuf::from(&unit.target_cwd),
        sandbox_path: PathBuf::from(if unit.sandbox_path.trim().is_empty() {
            &unit.target_cwd
        } else {
            &unit.sandbox_path
        }),
        isolation: order.isolation_mode.clone(),
        meta: unit.sandbox_meta.clone(),
    }
}

fn emit_order_snapshot(work_repo: &WorkRepo, events: &Arc<dyn EventBus>, order_id: &str) {
    if let Ok(Some(order)) = work_repo.get_order(order_id) {
        events.emit(DomainEvent::WorkOrderUpdated { order });
    }
}

fn make_phase_step(id: &str, title: &str, status: StepStatus, detail: String) -> ExecutionStep {
    let now = now_epoch_ms();
    ExecutionStep {
        id: id.to_string(),
        kind: StepKind::Phase,
        status,
        title: title.to_string(),
        file_path: String::new(),
        line_range: String::new(),
        added_lines: None,
        removed_lines: None,
        exit_code: None,
        command: String::new(),
        detail,
        started_at_ms: now,
        finished_at_ms: if status == StepStatus::Running {
            None
        } else {
            Some(now)
        },
    }
}

fn make_command_step(
    id: &str,
    command: &str,
    status: StepStatus,
    exit_code: Option<i32>,
    detail: String,
) -> ExecutionStep {
    let now = now_epoch_ms();
    ExecutionStep {
        id: id.to_string(),
        kind: StepKind::Command,
        status,
        title: strip_shell_wrapper(command),
        file_path: String::new(),
        line_range: String::new(),
        added_lines: None,
        removed_lines: None,
        exit_code,
        command: command.trim().to_string(),
        detail,
        started_at_ms: now,
        finished_at_ms: if status == StepStatus::Running {
            None
        } else {
            Some(now)
        },
    }
}

fn mark_running_steps_error(steps: &mut [ExecutionStep]) {
    let now = now_epoch_ms();
    for s in steps.iter_mut() {
        if s.status == StepStatus::Running {
            s.status = StepStatus::Error;
            if s.finished_at_ms.is_none() {
                s.finished_at_ms = Some(now);
            }
        }
    }
}

fn persist_unit_steps(work_repo: &WorkRepo, unit_id: &str, steps: &[ExecutionStep]) {
    if !steps.is_empty() {
        let compacted = compact_steps_for_storage(steps);
        let _ = work_repo.update_unit_activity_steps(unit_id, &compacted);
    }
}

fn summarize_reply(text: &str, max_chars: usize) -> String {
    let stripped = strip_self_directives(text);
    let clean: String = stripped
        .lines()
        .map(str::trim_end)
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with("[VERDICT:") && !t.starts_with("【结论:") && !t.starts_with("【结论：")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let total_chars = clean.chars().count();
    if total_chars <= max_chars {
        clean
    } else {
        let head: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Execute a single `WorkUnit` (Prepare Sandbox -> Setup Cmd -> Isolated Agent Turn ->
/// Capture Checkpoint -> Host Verify Command + Self-Repair Loop).
#[allow(clippy::too_many_arguments)]
pub async fn execute_work_unit(
    paths: AppPaths,
    db: Database,
    events: Arc<dyn EventBus>,
    sidecar: BuiltinSidecarManager,
    platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    interactions: Option<Arc<crate::application::runtime_interaction_hub::RuntimeInteractionHub>>,
    order: WorkOrder,
    stage: WorkStage,
    mut unit: WorkUnit,
    linked_docs: Vec<ProjectDoc>,
    prior_stage: Option<WorkStage>,
    rework_feedback: Option<String>,
    cancel: Arc<AtomicBool>,
) -> UnitRunOutcome {
    let work_repo = WorkRepo::new(db.clone());
    let agent_repo = AgentRepo::new(db.clone());
    let ws_repo = WorkspaceRepo::new(db.clone());
    let doc_repo = ProjectDocRepo::new(db.clone());
    let settings_repo = SettingsRepo::new(db.clone());

    let Some(mut agent) = agent_repo.get(&unit.agent_id).ok().flatten() else {
        let err = format!("Agent '{}' not found", unit.agent_id);
        let _ = work_repo.update_unit_state(
            &unit.id,
            &WorkUnitStatus::Failed,
            None,
            None,
            None,
            None,
            Some(&err),
        );
        return UnitRunOutcome::failed(unit.id, String::new(), String::new(), err);
    };

    // Enforce permission & isolation policy on the agent's CLI sandbox mode.
    // For Review stages, keep pure `knowledge_doc` reviews strictly `"readonly"`, while unlocking
    // sandbox command/test execution when inspecting a real isolated sandbox directory.
    let effective_driver_for_mode = if stage.stage_kind == WorkStageKind::Review {
        let has_real_sandbox = prior_stage.as_ref().is_some_and(|ps| {
            ps.units.iter().any(|u| {
                !u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                    && !u.driver_id.eq_ignore_ascii_case("direct_action")
                    && !u.sandbox_path.trim().is_empty()
            })
        });
        if has_real_sandbox {
            ""
        } else {
            "knowledge_doc"
        }
    } else {
        unit.driver_id.as_str()
    };
    agent.sandbox_mode = effective_cli_sandbox_mode_for_unit(
        &order.approval_policy,
        &order.isolation_mode,
        &stage.stage_kind,
        effective_driver_for_mode,
    )
    .to_string();

    let effective_ws_id = if !unit.workspace_id.trim().is_empty() {
        unit.workspace_id.as_str()
    } else {
        order.root_workspace_id.as_str()
    };
    let (resolved_setup_cmd, verify_cmd) = if !effective_ws_id.trim().is_empty() {
        ws_repo
            .resolve_effective_scripts(effective_ws_id)
            .unwrap_or_default()
    } else {
        (String::new(), String::new())
    };

    // Accumulate structured provider-agnostic execution steps across sandbox prep,
    // agent turns (namespaced by round), and host verification commands.
    let mut unit_steps: Vec<ExecutionStep> = unit.activity_steps.clone();

    // Resolve target directory & sandbox for Produce stages.
    let mut sandbox_handle: Option<SandboxHandle> = None;
    let effective_cwd: String = if stage.stage_kind == WorkStageKind::Produce {
        let target_dir = PathBuf::from(&unit.target_cwd);
        if unit.sandbox_path.trim().is_empty() {
            let _ = work_repo.update_unit_state(
                &unit.id,
                &WorkUnitStatus::Preparing,
                None,
                None,
                None,
                None,
                Some(""),
            );
            let prep_start = upsert_execution_step(
                &mut unit_steps,
                make_phase_step(
                    "phase:sandbox_prep",
                    "preparing_sandbox",
                    StepStatus::Running,
                    String::new(),
                ),
                MAX_LIVE_EXECUTION_STEPS,
            );
            emit_order_snapshot(&work_repo, &events, &order.id);
            events.emit(DomainEvent::WorkUnitProgress {
                order_id: order.id.clone(),
                unit_id: unit.id.clone(),
                status: "preparing".to_string(),
                activity: "preparing_sandbox".to_string(),
                stream_text: String::new(),
                thinking_text: String::new(),
                step_update: Some(prep_start),
            });

            let detected = if unit.driver_id.trim().is_empty() {
                detect_best_driver(&target_dir).driver_id
            } else {
                unit.driver_id.clone()
            };
            let driver_id_clone = detected.clone();
            let unit_id_clone = unit.id.clone();
            let target_dir_clone = target_dir.clone();
            let iso_clone = order.isolation_mode.clone();
            let paths_clone = paths.clone();
            let cancel_clone = cancel.clone();
            let ev_prep = events.clone();
            let oid_prep = order.id.clone();
            let uid_prep = unit.id.clone();
            let force_blank = unit
                .sandbox_meta
                .get("force_blank_sandbox")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let existing_meta_clone = unit.sandbox_meta.clone();

            let prep_res: AppResult<SandboxHandle> = tokio::task::spawn_blocking(move || {
                let on_progress = |activity: String| {
                    let step = make_phase_step(
                        "phase:sandbox_prep",
                        &activity,
                        StepStatus::Running,
                        String::new(),
                    );
                    ev_prep.emit(DomainEvent::WorkUnitProgress {
                        order_id: oid_prep.clone(),
                        unit_id: uid_prep.clone(),
                        status: "preparing".to_string(),
                        activity,
                        stream_text: String::new(),
                        thinking_text: String::new(),
                        step_update: Some(step),
                    });
                };
                if driver_id_clone.eq_ignore_ascii_case("direct_action") {
                    return crate::infra::work::drivers::direct_action::DirectActionDriver
                        .prepare_direct(
                            &unit_id_clone,
                            &target_dir_clone,
                            &iso_clone,
                            Some(&existing_meta_clone),
                        );
                }
                if force_blank && driver_id_clone == "file_asset" {
                    return crate::infra::work::drivers::file_asset::FileAssetDriver
                        .prepare_blank_sandbox(
                            &unit_id_clone,
                            &target_dir_clone,
                            &iso_clone,
                            &paths_clone,
                            Some(&existing_meta_clone),
                            Some(&on_progress),
                        );
                }
                let driver = find_driver(&driver_id_clone)
                    .ok_or_else(|| AppError::invalid("work.driver_not_found"))?;
                driver.prepare_sandbox_with_cancel(
                    &unit_id_clone,
                    &target_dir_clone,
                    &iso_clone,
                    &paths_clone,
                    &cancel_clone,
                    Some(&on_progress),
                )
            })
            .await
            .map_err(|e| AppError::internal(e.to_string()))
            .and_then(|r| r);

            match prep_res {
                Ok(handle) => {
                    let sb_str = handle.sandbox_path.to_string_lossy().into_owned();
                    let _ = work_repo.update_unit_sandbox(
                        &unit.id,
                        &handle.driver_id,
                        &sb_str,
                        &handle.meta,
                    );
                    unit.driver_id = handle.driver_id.clone();
                    unit.sandbox_path = sb_str.clone();
                    unit.sandbox_meta = handle.meta.clone();

                    // Zero-config invisible sandbox hydration (skipped for read-only & direct_action units).
                    let is_lightweight_unit = handle.driver_id.eq_ignore_ascii_case("knowledge_doc")
                        || handle.driver_id.eq_ignore_ascii_case("direct_action");
                    if order.isolation_mode == IsolationMode::Sandbox && !is_lightweight_unit {
                        let drv_id = handle.driver_id.clone();
                        let src_dir = handle.target_cwd.clone();
                        let sb_dir = handle.sandbox_path.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            hydrate_sandbox_env(&drv_id, &src_dir, &sb_dir);
                        })
                        .await;
                    }

                    let prep_done = upsert_execution_step(
                        &mut unit_steps,
                        make_phase_step(
                            "phase:sandbox_prep",
                            "preparing_sandbox",
                            StepStatus::Done,
                            String::new(),
                        ),
                        MAX_LIVE_EXECUTION_STEPS,
                    );
                    events.emit(DomainEvent::WorkUnitProgress {
                        order_id: order.id.clone(),
                        unit_id: unit.id.clone(),
                        status: "preparing".to_string(),
                        activity: String::new(),
                        stream_text: String::new(),
                        thinking_text: String::new(),
                        step_update: Some(prep_done),
                    });

                    // Run optional workspace `setup_cmd` once when a fresh isolated mutating sandbox initializes.
                    if order.isolation_mode == IsolationMode::Sandbox
                        && !is_lightweight_unit
                        && !resolved_setup_cmd.is_empty()
                    {
                        let setup_start = upsert_execution_step(
                            &mut unit_steps,
                            make_command_step(
                                "phase:setup",
                                &resolved_setup_cmd,
                                StepStatus::Running,
                                None,
                                String::new(),
                            ),
                            MAX_LIVE_EXECUTION_STEPS,
                        );
                        events.emit(DomainEvent::WorkUnitProgress {
                            order_id: order.id.clone(),
                            unit_id: unit.id.clone(),
                            status: "preparing".to_string(),
                            activity: resolved_setup_cmd.clone(),
                            stream_text: String::new(),
                            thinking_text: String::new(),
                            step_update: Some(setup_start),
                        });
                        let setup_cancel = bridge_atomic_cancel(&cancel);
                        let setup_res = run_shell_command_with_cancel(
                            &handle.sandbox_path,
                            &resolved_setup_cmd,
                            DEFAULT_VERIFY_TIMEOUT_SECS,
                            Some(&setup_cancel.0),
                        )
                        .await;
                        setup_cancel.1.abort();

                        match setup_res {
                            Ok(v) => {
                                let setup_done = upsert_execution_step(
                                    &mut unit_steps,
                                    make_command_step(
                                        "phase:setup",
                                        &resolved_setup_cmd,
                                        if v.passed {
                                            StepStatus::Done
                                        } else {
                                            StepStatus::Error
                                        },
                                        Some(v.exit_code),
                                        v.log_tail.clone(),
                                    ),
                                    MAX_LIVE_EXECUTION_STEPS,
                                );
                                events.emit(DomainEvent::WorkUnitProgress {
                                    order_id: order.id.clone(),
                                    unit_id: unit.id.clone(),
                                    status: "preparing".to_string(),
                                    activity: String::new(),
                                    stream_text: String::new(),
                                    thinking_text: String::new(),
                                    step_update: Some(setup_done),
                                });
                                let _ = work_repo.record_verification(
                                    &unit.id,
                                    "",
                                    "setup",
                                    &resolved_setup_cmd,
                                    v.passed,
                                    v.exit_code,
                                    &v.summary,
                                    &v.log_tail,
                                    &[],
                                    v.duration_ms,
                                );
                                if !v.passed {
                                    let err = format!(
                                        "Setup script failed (exit {}): {}",
                                        v.exit_code, v.summary
                                    );
                                    persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                                    let _ = work_repo.update_unit_state(
                                        &unit.id,
                                        &WorkUnitStatus::Failed,
                                        None,
                                        None,
                                        None,
                                        None,
                                        Some(&err),
                                    );
                                    emit_order_snapshot(&work_repo, &events, &order.id);
                                    return UnitRunOutcome::failed(
                                        unit.id,
                                        String::new(),
                                        String::new(),
                                        err,
                                    );
                                }
                            }
                            Err(e) => {
                                let err = if !e.detail.is_empty() { e.detail } else { e.code };
                                let _ = upsert_execution_step(
                                    &mut unit_steps,
                                    make_command_step(
                                        "phase:setup",
                                        &resolved_setup_cmd,
                                        StepStatus::Error,
                                        Some(-1),
                                        err.clone(),
                                    ),
                                    MAX_LIVE_EXECUTION_STEPS,
                                );
                                persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                                let _ = work_repo.update_unit_state(
                                    &unit.id,
                                    &WorkUnitStatus::Failed,
                                    None,
                                    None,
                                    None,
                                    None,
                                    Some(&err),
                                );
                                emit_order_snapshot(&work_repo, &events, &order.id);
                                return UnitRunOutcome::failed(
                                    unit.id,
                                    String::new(),
                                    String::new(),
                                    err,
                                );
                            }
                        }
                    }

                    persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                    emit_order_snapshot(&work_repo, &events, &order.id);
                    sandbox_handle = Some(handle);
                    sb_str
                }
                Err(err) => {
                    if err.code == "work.cancelled" || cancel.load(Ordering::Relaxed) {
                        let prep_err = upsert_execution_step(
                            &mut unit_steps,
                            make_phase_step(
                                "phase:sandbox_prep",
                                "preparing_sandbox",
                                StepStatus::Error,
                                "cancelled".to_string(),
                            ),
                            MAX_LIVE_EXECUTION_STEPS,
                        );
                        persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                        events.emit(DomainEvent::WorkUnitProgress {
                            order_id: order.id.clone(),
                            unit_id: unit.id.clone(),
                            status: "cancelled".to_string(),
                            activity: String::new(),
                            stream_text: String::new(),
                            thinking_text: String::new(),
                            step_update: Some(prep_err),
                        });
                        return UnitRunOutcome::failed(
                            unit.id,
                            String::new(),
                            String::new(),
                            "cancelled".to_string(),
                        );
                    }
                    let err_code = err.code.clone();
                    let err_params = err.params.clone();
                    let msg = if !err.detail.is_empty() {
                        err.detail
                    } else {
                        err.code
                    };
                    if !err_code.is_empty() {
                        unit.sandbox_meta
                            .insert("error_code".to_string(), serde_json::json!(err_code));
                        if !err_params.is_empty() {
                            unit.sandbox_meta.insert(
                                "error_params".to_string(),
                                serde_json::Value::Object(err_params),
                            );
                        }
                        let _ = work_repo.update_unit_sandbox(
                            &unit.id,
                            &unit.driver_id,
                            &unit.sandbox_path,
                            &unit.sandbox_meta,
                        );
                    }
                    let prep_err = upsert_execution_step(
                        &mut unit_steps,
                        make_phase_step(
                            "phase:sandbox_prep",
                            "preparing_sandbox",
                            StepStatus::Error,
                            msg.clone(),
                        ),
                        MAX_LIVE_EXECUTION_STEPS,
                    );
                    persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                    let _ = work_repo.update_unit_state(
                        &unit.id,
                        &WorkUnitStatus::Failed,
                        None,
                        None,
                        None,
                        None,
                        Some(&msg),
                    );
                    events.emit(DomainEvent::WorkUnitProgress {
                        order_id: order.id.clone(),
                        unit_id: unit.id.clone(),
                        status: "failed".to_string(),
                        activity: String::new(),
                        stream_text: String::new(),
                        thinking_text: String::new(),
                        step_update: Some(prep_err),
                    });
                    emit_order_snapshot(&work_repo, &events, &order.id);
                    return UnitRunOutcome::failed(unit.id, String::new(), String::new(), msg);
                }
            }
        } else {
            let handle = sandbox_handle_from_unit(&unit, &order);
            let sb_str = handle.sandbox_path.to_string_lossy().into_owned();
            sandbox_handle = Some(handle);
            sb_str
        }
    } else {
        // Review stage runs directly inside the preceding Produce unit's isolated sandbox directory
        // (preferring the first unit with a live sandbox_path) so the CLI harness can natively read
        // files and execute tests without diff stuffing.
        prior_stage
            .as_ref()
            .and_then(|ps| {
                ps.units
                    .iter()
                    .find(|u| {
                        !u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                            && !u.sandbox_path.trim().is_empty()
                    })
                    .map(|u| u.sandbox_path.clone())
                    .or_else(|| {
                        ps.units
                            .first()
                            .map(|u| {
                                if !u.sandbox_path.trim().is_empty() {
                                    u.sandbox_path.clone()
                                } else {
                                    u.target_cwd.clone()
                                }
                            })
                    })
            })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| unit.target_cwd.clone())
    };

    let fallback_ws = default_workspace_dir();
    let settings = settings_repo
        .get(&fallback_ws)
        .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));

    let prompt_locale = PromptLocale::from_code(&settings.locale);

    // Resolve minimal per-turn One Platform MCP capability scope:
    // - Local code/file/test ops stay 100% on the CLI's native harness (never wrapped in MCP).
    // - Platform ops only: `submit_review_verdict` on Review stages + read-only Project Space
    //   docs ONLY when the project actually has stored docs (0 tools = zero schema overhead).
    let provider_supports_mcp = adapter_capabilities(&agent.provider)
        .map(|c| c.supports_platform_mcp)
        .unwrap_or(false);
    let root_ws_id = if !effective_ws_id.trim().is_empty() {
        ws_repo
            .resolve_root_workspace(effective_ws_id)
            .ok()
            .flatten()
            .map(|(rid, _)| rid)
            .unwrap_or_else(|| effective_ws_id.to_string())
    } else {
        order.root_workspace_id.clone()
    };
    let has_project_docs = !root_ws_id.trim().is_empty()
        && (!linked_docs.is_empty()
            || doc_repo
                .list_published_by_root(&root_ws_id, 12)
                .unwrap_or_default()
                .iter()
                .any(|d| !d.is_folder()));
    let is_review_stage = stage.stage_kind == WorkStageKind::Review;
    let review_valid_unit_ids: Vec<String> = if is_review_stage {
        prior_stage
            .as_ref()
            .map(|ps| ps.units.iter().map(|u| u.id.clone()).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let predecessor_handoff = if prior_stage.is_none() && !order.depends_on_order_ids.is_empty() {
        crate::application::work::order_lifecycle::build_predecessors_handoff_summary(
            &work_repo,
            &order.depends_on_order_ids,
            prompt_locale,
        )
    } else {
        String::new()
    };
    let prior_join_summary = prior_stage
        .as_ref()
        .map(|s| s.join_summary.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(predecessor_handoff.as_str());

    let mut verify_failure_tail: Option<String> = None;
    let mut retries = unit.retry_count;

    let (last_reply, last_summary, last_review_verdict) = loop {
        let next_round = unit.current_round + 1;
        let _ = work_repo.update_unit_state(
            &unit.id,
            &WorkUnitStatus::Running,
            Some(next_round),
            Some(retries),
            None,
            None,
            Some(""),
        );
        emit_order_snapshot(&work_repo, &events, &order.id);
        events.emit(DomainEvent::WorkUnitProgress {
            order_id: order.id.clone(),
            unit_id: unit.id.clone(),
            status: "running".to_string(),
            activity: String::new(),
            stream_text: String::new(),
            thinking_text: String::new(),
            step_update: None,
        });

        let is_readonly_unit = agent.sandbox_mode == "readonly";
        let workspace_read_root = if is_readonly_unit
            && !effective_cwd.trim().is_empty()
            && Path::new(effective_cwd.trim()).is_dir()
        {
            effective_cwd.trim().to_string()
        } else {
            String::new()
        };
        let should_mount_mcp = provider_supports_mcp
            && (is_review_stage || has_project_docs || !workspace_read_root.is_empty());
        let mcp_lease = if should_mount_mcp {
            platform_mcp.as_ref().and_then(|srv| {
                let lease = srv.register_turn(McpTurnScope {
                    turn_key: format!("work:{}:r{}", unit.id, next_round),
                    room_id: order.source_room_id.clone(),
                    agent_id: agent.id.clone(),
                    agent_name: agent.name.clone(),
                    root_workspace_id: root_ws_id.clone(),
                    work_order_id: order.id.clone(),
                    is_group_chat: false,
                    allow_workbench: false,
                    allow_profile: false,
                    allow_room_nickname: false,
                    allow_learnings: false,
                    allow_project_docs: has_project_docs,
                    allow_room_docs: false,
                    allow_handoff: false,
                    allow_room_topics: false,
                    allow_review_verdict: is_review_stage,
                    review_valid_unit_ids: review_valid_unit_ids.clone(),
                    workspace_read_root: workspace_read_root.clone(),
                    ..Default::default()
                });
                if lease.mount().allowed_tools.is_empty() {
                    None
                } else {
                    Some(lease)
                }
            })
        } else {
            None
        };
        let has_review_mcp = is_review_stage
            && mcp_lease.as_ref().is_some_and(|l| {
                l.mount()
                    .allowed_tools
                    .iter()
                    .any(|t| t == "submit_review_verdict")
            });
        let base_interaction_handler: Option<
            Arc<dyn crate::domain::runtime_interaction::RuntimeInteractionHandler>,
        > = interactions
            .as_ref()
            .map(|h| h.clone() as Arc<dyn crate::domain::runtime_interaction::RuntimeInteractionHandler>);
        let is_lazy_inplace_unit = unit
            .sandbox_meta
            .get("lazy_inplace")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let lazy_sb_root_opt = if is_lazy_inplace_unit {
            unit.sandbox_meta
                .get("sandbox_root")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
        } else {
            None
        };
        let interaction_handler: Option<
            Arc<dyn crate::domain::runtime_interaction::RuntimeInteractionHandler>,
        > = match (base_interaction_handler, lazy_sb_root_opt.clone()) {
            (Some(inner), Some(sb_root)) => Some(Arc::new(
                crate::infra::work::drivers::file_asset::LazyBackupInteractionHandler::new(
                    inner,
                    PathBuf::from(unit.target_cwd.trim()),
                    sb_root,
                ),
            )),
            (other, _) => other,
        };
        let interaction_ctx = interaction_handler.as_ref().map(|_| {
            crate::domain::runtime_interaction::RuntimeInteractionContext {
                provider_id: agent.provider.clone(),
                agent_id: agent.id.clone(),
                agent_name: agent.name.clone(),
                room_id: order.source_room_id.clone(),
                order_id: order.id.clone(),
                unit_id: unit.id.clone(),
            }
        });
        let local_ctx = LocalProviderContext {
            sidecar: sidecar.clone(),
            runtime_dir: Some(paths.runtime_dir.clone()),
            ollama_base_url: settings.ollama_base_url.clone(),
            builtin_default_model: settings.builtin_model_id.clone(),
            acp_agents: settings.acp_agents.clone(),
            provider_configs: settings.provider_configs.clone(),
            json_schema: None,
            platform_mcp: mcp_lease.as_ref().map(|l| l.mount().clone()),
            interaction_handler,
            interaction_ctx,
            runtime_pool: None,
            persistent_slot_key: None,
        };

        let prompt = if is_review_stage {
            if let Some(ref ps) = prior_stage {
                build_review_prompt(
                    &order,
                    &stage,
                    &agent,
                    &linked_docs,
                    ps,
                    has_review_mcp,
                    prompt_locale,
                )
            } else {
                build_produce_prompt(
                    &order,
                    &stage,
                    &unit,
                    &agent,
                    &linked_docs,
                    prior_join_summary,
                    rework_feedback.as_deref(),
                    None,
                    prompt_locale,
                )
            }
        } else {
            build_produce_prompt(
                &order,
                &stage,
                &unit,
                &agent,
                &linked_docs,
                prior_join_summary,
                rework_feedback.as_deref(),
                verify_failure_tail.as_deref(),
                prompt_locale,
            )
        };

        let cwd_for_turn = if effective_cwd.trim().is_empty() {
            fallback_ws.as_str()
        } else {
            effective_cwd.as_str()
        };
        let synthetic_room = build_sandbox_room(&unit, cwd_for_turn);
        // Depart with memory (all CLIs): on Round 1 (empty `unit.provider_session_id`), fork from
        // the executing agent's live room session so the ephemeral work session inherits full
        // group-chat alignment while keeping tool noise isolated from the main room session.
        let room_fork_source_sid = if unit.provider_session_id.trim().is_empty()
            && !order.source_room_id.trim().is_empty()
        {
            RoomRepo::new(db.clone())
                .get_session(&order.source_room_id, &agent.id)
                .ok()
                .map(|s| s.provider_session_id.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let ev_stream = events.clone();
        let db_for_sid = db.clone();
        let live_unit_sid = Arc::new(std::sync::Mutex::new(unit.provider_session_id.clone()));
        let live_unit_sid_cb = live_unit_sid.clone();
        let fork_guard_sid = room_fork_source_sid.clone();
        let oid = order.id.clone();
        let uid_s = unit.id.clone();
        let round_prefix = format!("r{next_round}:");
        let on_stream: StreamCallback = Arc::new(move |progress| {
            if let Some(raw_sid) = progress
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && (fork_guard_sid.is_empty() || *s != fork_guard_sid))
            {
                let should_persist = {
                    let mut sid_guard = live_unit_sid_cb
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if *sid_guard != raw_sid {
                        *sid_guard = raw_sid.to_string();
                        true
                    } else {
                        false
                    }
                };
                if should_persist {
                    let _ = WorkRepo::new(db_for_sid.clone())
                        .set_unit_provider_session_id(&uid_s, raw_sid);
                }
            }
            if progress.text.is_empty()
                && progress.thinking.is_empty()
                && progress.activity.is_empty()
                && progress.step_update.is_none()
            {
                return;
            }
            let step_update = progress.step_update.map(|mut s| {
                s.id = format!("{round_prefix}{}", s.id);
                s
            });
            ev_stream.emit(DomainEvent::WorkUnitProgress {
                order_id: oid.clone(),
                unit_id: uid_s.clone(),
                status: "running".to_string(),
                activity: progress.activity,
                stream_text: progress.text,
                thinking_text: progress.thinking,
                step_update,
            });
        });

        let turn_started = std::time::Instant::now();
        let (turn_cancel_tok, turn_cancel_guard) = bridge_atomic_cancel(&cancel);
        let turn_ctrl = TurnControl::new(
            format!("work_unit_{}_r{}", unit.id, next_round),
            order.space_id.clone(),
            turn_cancel_tok.clone(),
        )
        .with_mcp_scope_turn_id(
            mcp_lease
                .as_ref()
                .map(|l| l.mount().server_name.clone())
                .unwrap_or_default(),
        );
        let mut turn = run_provider_turn_controlled(
            &agent.provider,
            &agent,
            &synthetic_room,
            &prompt,
            &unit.provider_session_id,
            &room_fork_source_sid,
            &[],
            NO_TIMEOUT_SECS,
            Some(&local_ctx),
            Some(on_stream.clone()),
            &turn_ctrl,
        )
        .await;
        // P0-8 explicit fork->fresh re-acquire ONLY when confirmed zero prompt bytes were sent.
        if unit.provider_session_id.trim().is_empty()
            && !room_fork_source_sid.trim().is_empty()
            && turn.returncode != 0
            && !turn.outcome_unknown
            && !turn_ctrl.was_prompt_sent()
            && turn.error_code == "provider.session_unavailable"
            && !cancel.load(Ordering::Relaxed)
        {
            let fresh_ctrl = TurnControl::new(
                format!("work_unit_{}_r{}_fresh", unit.id, next_round),
                order.space_id.clone(),
                turn_cancel_tok.clone(),
            );
            turn = run_provider_turn_controlled(
                &agent.provider,
                &agent,
                &synthetic_room,
                &prompt,
                "",
                "",
                &[],
                NO_TIMEOUT_SECS,
                Some(&local_ctx),
                Some(on_stream),
                &fresh_ctrl,
            )
            .await;
        }
        turn_cancel_guard.abort();
        let mut turn_wall_ms = turn_started.elapsed().as_millis() as u64;

        unit.current_round = next_round;
        let returned_sid = turn.session_id.trim();
        if !returned_sid.is_empty()
            && (room_fork_source_sid.is_empty() || returned_sid != room_fork_source_sid)
        {
            unit.provider_session_id = returned_sid.to_string();
        } else {
            let persisted = live_unit_sid
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if !persisted.is_empty()
                && (room_fork_source_sid.is_empty() || persisted != room_fork_source_sid)
            {
                unit.provider_session_id = persisted;
            }
        }
        for mut st in std::mem::take(&mut turn.activity_steps) {
            st.id = format!("r{next_round}:{}", st.id);
            let _ = upsert_execution_step(&mut unit_steps, st, MAX_LIVE_EXECUTION_STEPS);
        }

        // Deterministic 1-shot in-session recovery: if a read-only Workbench unit aborted with
        // empty text after a non-file-write (e.g. shell/command) denial, keep the MCP lease alive
        // and nudge the agent to complete its report using built-in file tools or MCP read tools.
        if is_readonly_unit
            && turn.text.trim().is_empty()
            && !turn.denied_actions.is_empty()
            && !has_explicit_write_denial(&turn.denied_actions)
            && !cancel.load(Ordering::Relaxed)
        {
            let blocked_list = turn.denied_actions.join(", ");
            let recovery_prompt = build_work_readonly_recovery_prompt(&blocked_list, prompt_locale);
            let rec_prefix = format!("r{next_round}_rec:");
            let ev_rec = events.clone();
            let oid_rec = order.id.clone();
            let uid_rec = unit.id.clone();
            let on_rec_stream: StreamCallback = Arc::new(move |progress| {
                if progress.text.is_empty()
                    && progress.thinking.is_empty()
                    && progress.activity.is_empty()
                    && progress.step_update.is_none()
                {
                    return;
                }
                let step_update = progress.step_update.map(|mut s| {
                    s.id = format!("{rec_prefix}{}", s.id);
                    s
                });
                ev_rec.emit(DomainEvent::WorkUnitProgress {
                    order_id: oid_rec.clone(),
                    unit_id: uid_rec.clone(),
                    status: "running".to_string(),
                    activity: progress.activity,
                    stream_text: progress.text,
                    thinking_text: progress.thinking,
                    step_update,
                });
            });
            let rec_started = std::time::Instant::now();
            let (rec_cancel_tok, rec_cancel_guard) = bridge_atomic_cancel(&cancel);
            let rec_ctrl = TurnControl::new(
                format!("work_unit_{}_r{}_rec", unit.id, next_round),
                order.space_id.clone(),
                rec_cancel_tok,
            );
            let mut rec_turn = run_provider_turn_controlled(
                &agent.provider,
                &agent,
                &synthetic_room,
                &recovery_prompt,
                &unit.provider_session_id,
                "",
                &[],
                NO_TIMEOUT_SECS,
                Some(&local_ctx),
                Some(on_rec_stream),
                &rec_ctrl,
            )
            .await;
            rec_cancel_guard.abort();
            turn_wall_ms = turn_wall_ms.saturating_add(rec_started.elapsed().as_millis() as u64);
            if !rec_turn.session_id.trim().is_empty() {
                unit.provider_session_id = rec_turn.session_id.clone();
            }
            for mut st in std::mem::take(&mut rec_turn.activity_steps) {
                st.id = format!("r{next_round}_rec:{}", st.id);
                let _ = upsert_execution_step(&mut unit_steps, st, MAX_LIVE_EXECUTION_STEPS);
            }
            let merged_usage = rec_turn.usage.take().or_else(|| turn.usage.take());
            turn = ProviderTurnResult {
                activity_steps: Vec::new(),
                usage: merged_usage,
                ..rec_turn
            };
        }

        persist_unit_turn_telemetry(
            &work_repo,
            &mut unit,
            &agent.provider,
            turn.usage.as_ref(),
            turn_wall_ms,
            &prompt,
            &turn.text,
            &turn.thinking,
        );

        let mcp_effects = mcp_lease.map(|l| l.finish()).unwrap_or_default();

        let turn_failed = turn.returncode != 0 || !turn.error.trim().is_empty();
        if turn_failed {
            mark_running_steps_error(&mut unit_steps);
            persist_unit_steps(&work_repo, &unit.id, &unit_steps);
            let err = if !turn.error.trim().is_empty() {
                turn.error
            } else if !turn.raw_stderr.trim().is_empty() {
                turn.raw_stderr
            } else if !turn.text.trim().is_empty() {
                turn.text
            } else {
                turn.error_code
            };
            // Best-effort checkpoint capture on failure/interruption so files already written in
            // the sandbox remain visible to the user (instead of showing 0 artifacts) and Retry
            // can resume cleanly with both partial files and preserved `provider_session_id`.
            if stage.stage_kind == WorkStageKind::Produce {
                if let Some(ref handle) = sandbox_handle {
                    let handle_clone = handle.clone();
                    let round_num = unit.current_round;
                    if let Ok(Ok(cap)) = tokio::task::spawn_blocking(move || {
                        let driver = find_driver(&handle_clone.driver_id)
                            .ok_or_else(|| AppError::invalid("work.driver_not_found"))?;
                        driver.capture_checkpoint(&handle_clone, round_num)
                    })
                    .await
                    {
                        if !cap.artifacts.is_empty() {
                            let _ = work_repo.record_checkpoint(
                                &unit.id,
                                unit.current_round,
                                &cap.ref_token,
                                &cap.summary,
                                &cap.artifacts,
                            );
                        }
                    }
                }
            }
            let _ = work_repo.update_unit_state(
                &unit.id,
                &WorkUnitStatus::Failed,
                Some(unit.current_round),
                Some(retries),
                Some(&unit.provider_session_id),
                None,
                Some(&err),
            );
            events.emit(DomainEvent::WorkUnitProgress {
                order_id: order.id.clone(),
                unit_id: unit.id.clone(),
                status: "failed".to_string(),
                activity: String::new(),
                stream_text: String::new(),
                thinking_text: String::new(),
                step_update: None,
            });
            emit_order_snapshot(&work_repo, &events, &order.id);
            return UnitRunOutcome::failed(unit.id, String::new(), String::new(), err);
        }

        let reply_now = turn.text.clone();
        let mcp_verdict_now = mcp_effects.review_verdict;
        let is_knowledge_unit = unit.driver_id.eq_ignore_ascii_case("knowledge_doc");
        let is_direct_action_unit = unit.driver_id.eq_ignore_ascii_case("direct_action");
        // Pure read-only knowledge units and direct_action units deliver their full Markdown report
        // via `summary`, so preserve up to 16,000 chars instead of truncating to a short diff blurb.
        let summary_cap = if is_knowledge_unit || is_direct_action_unit {
            16_000
        } else {
            1_600
        };
        let mut summary_now = summarize_reply(&reply_now, summary_cap);
        if summary_now.trim().is_empty() {
            if let Some(ref mv) = mcp_verdict_now {
                summary_now = mv.summary.clone();
            }
        }

        // Empty-report hard guard: a read-only `knowledge_doc` unit that produced zero visible
        // report text must NEVER be marked Delivered or masked with a fake "done" placeholder.
        if is_knowledge_unit && summary_now.trim().is_empty() && mcp_verdict_now.is_none() {
            let err = if !turn.denied_actions.is_empty() {
                match prompt_locale {
                    PromptLocale::ZhCn => format!(
                        "只读调研未产出正文报告：工具调用被只读模式拦截（{}），纠偏后仍无有效内容。",
                        turn.denied_actions.join("、")
                    ),
                    PromptLocale::EnUs => format!(
                        "Read-only research produced no report body after denied tool call(s): {}",
                        turn.denied_actions.join(", ")
                    ),
                }
            } else {
                match prompt_locale {
                    PromptLocale::ZhCn => "只读调研未产出正文报告（模型返回空内容）。".to_string(),
                    PromptLocale::EnUs => "Read-only research produced an empty report.".to_string(),
                }
            };
            mark_running_steps_error(&mut unit_steps);
            persist_unit_steps(&work_repo, &unit.id, &unit_steps);
            let _ = work_repo.update_unit_state(
                &unit.id,
                &WorkUnitStatus::Failed,
                Some(unit.current_round),
                Some(retries),
                Some(&unit.provider_session_id),
                Some(""),
                Some(&err),
            );
            events.emit(DomainEvent::WorkUnitProgress {
                order_id: order.id.clone(),
                unit_id: unit.id.clone(),
                status: "failed".to_string(),
                activity: String::new(),
                stream_text: String::new(),
                thinking_text: String::new(),
                step_update: None,
            });
            emit_order_snapshot(&work_repo, &events, &order.id);
            return UnitRunOutcome::failed(unit.id, String::new(), String::new(), err);
        }

        // Capture immutable checkpoint & host-verified artifact list for Produce units.
        let mut checkpoint_id = String::new();
        let mut captured_artifacts: Vec<CapturedArtifact> = Vec::new();
        if stage.stage_kind == WorkStageKind::Produce {
            if let Some(ref handle) = sandbox_handle {
                if let Some(ref sb_root) = lazy_sb_root_opt {
                    let step_paths: Vec<String> = unit_steps
                        .iter()
                        .filter(|s| !s.file_path.trim().is_empty())
                        .map(|s| s.file_path.clone())
                        .collect();
                    crate::infra::work::drivers::file_asset::record_post_turn_paths(
                        &handle.target_cwd,
                        sb_root,
                        &step_paths,
                    );
                }
                let handle_clone = handle.clone();
                let round_num = unit.current_round;
                let cap_res = tokio::task::spawn_blocking(move || {
                    let driver = find_driver(&handle_clone.driver_id)
                        .ok_or_else(|| AppError::invalid("work.driver_not_found"))?;
                    driver.capture_checkpoint(&handle_clone, round_num)
                })
                .await
                .map_err(|e| AppError::internal(e.to_string()))
                .and_then(|r| r);

                match cap_res {
                    Ok(cap) => {
                        match work_repo.record_checkpoint(
                            &unit.id,
                            unit.current_round,
                            &cap.ref_token,
                            &cap.summary,
                            &cap.artifacts,
                        ) {
                            Ok(cp) => {
                                checkpoint_id = cp.id;
                                captured_artifacts = cap.artifacts;
                                persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                                emit_order_snapshot(&work_repo, &events, &order.id);
                            }
                            Err(e) => {
                                let err = if !e.detail.is_empty() { e.detail } else { e.code };
                                persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                                let _ = work_repo.update_unit_state(
                                    &unit.id,
                                    &WorkUnitStatus::Failed,
                                    Some(unit.current_round),
                                    Some(retries),
                                    Some(&unit.provider_session_id),
                                    Some(&summary_now),
                                    Some(&err),
                                );
                                emit_order_snapshot(&work_repo, &events, &order.id);
                                return UnitRunOutcome::failed(unit.id, reply_now, summary_now, err);
                            }
                        }
                    }
                    Err(e) => {
                        let err = if !e.detail.is_empty() { e.detail } else { e.code };
                        persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                        let _ = work_repo.update_unit_state(
                            &unit.id,
                            &WorkUnitStatus::Failed,
                            Some(unit.current_round),
                            Some(retries),
                            Some(&unit.provider_session_id),
                            Some(&summary_now),
                            Some(&err),
                        );
                        emit_order_snapshot(&work_repo, &events, &order.id);
                        return UnitRunOutcome::failed(unit.id, reply_now, summary_now, err);
                    }
                }
            }
        }

        // Run objective host-side verification for sandbox file-mutating Produce units only
        // (read-only knowledge & lightweight direct_action stages never trigger code build verification).
        let is_knowledge_unit = unit.driver_id.eq_ignore_ascii_case("knowledge_doc");
        let is_direct_action_unit = unit.driver_id.eq_ignore_ascii_case("direct_action");
        let (effective_verify_cmd, is_explicit_verify) =
            if stage.stage_kind == WorkStageKind::Produce
                && !is_knowledge_unit
                && !is_direct_action_unit
            {
                if !verify_cmd.is_empty() {
                    (verify_cmd.clone(), true)
                } else {
                    let inferred =
                        infer_auto_verify_command(&PathBuf::from(&effective_cwd), &captured_artifacts)
                            .unwrap_or_default();
                    (inferred, false)
                }
            } else {
                (String::new(), false)
            };

        if !effective_verify_cmd.is_empty() {
            let verify_step_id = format!("phase:verify:{}", unit.current_round);
            let verify_start = upsert_execution_step(
                &mut unit_steps,
                make_command_step(
                    &verify_step_id,
                    &effective_verify_cmd,
                    StepStatus::Running,
                    None,
                    String::new(),
                ),
                MAX_LIVE_EXECUTION_STEPS,
            );
            let _ = work_repo.update_unit_state(
                &unit.id,
                &WorkUnitStatus::Verifying,
                Some(unit.current_round),
                Some(retries),
                Some(&unit.provider_session_id),
                Some(&summary_now),
                Some(""),
            );
            emit_order_snapshot(&work_repo, &events, &order.id);
            events.emit(DomainEvent::WorkUnitProgress {
                order_id: order.id.clone(),
                unit_id: unit.id.clone(),
                status: "verifying".to_string(),
                activity: effective_verify_cmd.clone(),
                stream_text: String::new(),
                thinking_text: String::new(),
                step_update: Some(verify_start),
            });

            let sb_for_verify = PathBuf::from(&effective_cwd);
            let (verify_cancel_tok, verify_cancel_guard) = bridge_atomic_cancel(&cancel);
            let v_res = run_shell_command_with_cancel(
                &sb_for_verify,
                &effective_verify_cmd,
                DEFAULT_VERIFY_TIMEOUT_SECS,
                Some(&verify_cancel_tok),
            )
            .await;
            verify_cancel_guard.abort();

            match v_res {
                Ok(v) => {
                    let verify_done = upsert_execution_step(
                        &mut unit_steps,
                        make_command_step(
                            &verify_step_id,
                            &effective_verify_cmd,
                            if v.passed {
                                StepStatus::Done
                            } else {
                                StepStatus::Error
                            },
                            Some(v.exit_code),
                            v.log_tail.clone(),
                        ),
                        MAX_LIVE_EXECUTION_STEPS,
                    );
                    events.emit(DomainEvent::WorkUnitProgress {
                        order_id: order.id.clone(),
                        unit_id: unit.id.clone(),
                        status: "verifying".to_string(),
                        activity: String::new(),
                        stream_text: String::new(),
                        thinking_text: String::new(),
                        step_update: Some(verify_done),
                    });
                    persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                    let verifier_id = if is_explicit_verify { "command" } else { "auto" };
                    let _ = work_repo.record_verification(
                        &unit.id,
                        &checkpoint_id,
                        verifier_id,
                        &effective_verify_cmd,
                        v.passed,
                        v.exit_code,
                        &v.summary,
                        &v.log_tail,
                        &[],
                        v.duration_ms,
                    );
                    emit_order_snapshot(&work_repo, &events, &order.id);
                    if !v.passed {
                        let max_retries = if is_explicit_verify {
                            MAX_AUTO_VERIFY_RETRIES
                        } else {
                            1
                        };
                        if retries < max_retries {
                            retries += 1;
                            verify_failure_tail = Some(v.log_tail);
                            continue;
                        }
                        // Explicit project verification gates fail strictly; zero-config auto
                        // checks surface the failure badge & log to Review/Human without deadlocking.
                        if is_explicit_verify {
                            let err = format!(
                                "Verification failed after {} retries: {}",
                                retries, v.summary
                            );
                            let _ = work_repo.update_unit_state(
                                &unit.id,
                                &WorkUnitStatus::Failed,
                                Some(unit.current_round),
                                Some(retries),
                                Some(&unit.provider_session_id),
                                Some(&summary_now),
                                Some(&err),
                            );
                            emit_order_snapshot(&work_repo, &events, &order.id);
                            return UnitRunOutcome::failed(unit.id, reply_now, summary_now, err);
                        }
                    }
                }
                Err(e) => {
                    let err = if !e.detail.is_empty() { e.detail } else { e.code };
                    let verify_err = upsert_execution_step(
                        &mut unit_steps,
                        make_command_step(
                            &verify_step_id,
                            &effective_verify_cmd,
                            StepStatus::Error,
                            Some(-1),
                            err.clone(),
                        ),
                        MAX_LIVE_EXECUTION_STEPS,
                    );
                    events.emit(DomainEvent::WorkUnitProgress {
                        order_id: order.id.clone(),
                        unit_id: unit.id.clone(),
                        status: "verifying".to_string(),
                        activity: String::new(),
                        stream_text: String::new(),
                        thinking_text: String::new(),
                        step_update: Some(verify_err),
                    });
                    persist_unit_steps(&work_repo, &unit.id, &unit_steps);
                    if is_explicit_verify {
                        let _ = work_repo.update_unit_state(
                            &unit.id,
                            &WorkUnitStatus::Failed,
                            Some(unit.current_round),
                            Some(retries),
                            Some(&unit.provider_session_id),
                            Some(&summary_now),
                            Some(&err),
                        );
                        emit_order_snapshot(&work_repo, &events, &order.id);
                        return UnitRunOutcome::failed(unit.id, reply_now, summary_now, err);
                    }
                }
            }
        }

        break (reply_now, summary_now, mcp_verdict_now);
    };

    persist_unit_steps(&work_repo, &unit.id, &unit_steps);
    let _ = work_repo.update_unit_state(
        &unit.id,
        &WorkUnitStatus::Completed,
        Some(unit.current_round),
        Some(retries),
        Some(&unit.provider_session_id),
        Some(&last_summary),
        Some(""),
    );
    events.emit(DomainEvent::WorkUnitProgress {
        order_id: order.id.clone(),
        unit_id: unit.id.clone(),
        status: "completed".to_string(),
        activity: String::new(),
        stream_text: String::new(),
        thinking_text: String::new(),
        step_update: None,
    });
    emit_order_snapshot(&work_repo, &events, &order.id);

    UnitRunOutcome {
        unit_id: unit.id,
        succeeded: true,
        reply_text: last_reply,
        summary: last_summary,
        error: String::new(),
        review_verdict: last_review_verdict,
    }
}

/// Invoke the initiating Parent Agent in strictly read-only mode to synthesize all completed
/// background sub-agent reports into ONE clean Markdown report (`body + [SUMMARY: ...]`)
/// ready to be posted back to the originating group chat.
#[allow(clippy::too_many_arguments)]
pub async fn run_parent_synthesis(
    paths: AppPaths,
    db: Database,
    sidecar: BuiltinSidecarManager,
    platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    order: &WorkOrder,
    stage: &WorkStage,
    linked_docs: &[ProjectDoc],
    fallback_summary: &str,
) -> String {
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let settings_repo = SettingsRepo::new(db);
    let Some(mut parent_agent) = agent_repo.get(order.parent_agent_id.trim()).ok().flatten() else {
        return fallback_summary.to_string();
    };
    parent_agent.sandbox_mode = "readonly".to_string();

    let fallback_ws = default_workspace_dir();
    let settings = settings_repo
        .get(&fallback_ws)
        .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));
    let prompt_locale = PromptLocale::from_code(&settings.locale);

    let synth_cwd = stage
        .units
        .first()
        .map(|u| {
            if !u.target_cwd.trim().is_empty() {
                u.target_cwd.clone()
            } else {
                u.sandbox_path.clone()
            }
        })
        .unwrap_or_default();
    let workspace_read_root =
        if !synth_cwd.trim().is_empty() && Path::new(synth_cwd.trim()).is_dir() {
            synth_cwd.trim().to_string()
        } else {
            String::new()
        };
    let parent_supports_mcp = adapter_capabilities(&parent_agent.provider)
        .map(|c| c.supports_platform_mcp)
        .unwrap_or(false);
    let mcp_lease = if parent_supports_mcp && !workspace_read_root.is_empty() {
        platform_mcp.as_ref().and_then(|srv| {
            let lease = srv.register_turn(McpTurnScope {
                turn_key: format!("work_synth:{}", order.id),
                room_id: order.source_room_id.clone(),
                agent_id: parent_agent.id.clone(),
                agent_name: parent_agent.name.clone(),
                root_workspace_id: order.root_workspace_id.clone(),
                work_order_id: order.id.clone(),
                workspace_read_root: workspace_read_root.clone(),
                ..Default::default()
            });
            if lease.mount().allowed_tools.is_empty() {
                None
            } else {
                Some(lease)
            }
        })
    } else {
        None
    };
    let local_ctx = LocalProviderContext {
        sidecar,
        runtime_dir: Some(paths.runtime_dir.clone()),
        ollama_base_url: settings.ollama_base_url.clone(),
        builtin_default_model: settings.builtin_model_id.clone(),
        acp_agents: settings.acp_agents.clone(),
        provider_configs: settings.provider_configs.clone(),
        json_schema: None,
        platform_mcp: mcp_lease.as_ref().map(|l| l.mount().clone()),
        interaction_handler: None,
        interaction_ctx: None,
        runtime_pool: None,
        persistent_slot_key: None,
    };

    let synth_room = Room {
        id: format!("work_synth_{}", order.id),
        name: order.title.clone(),
        kind: "group".to_string(),
        chat_mode: "group".to_string(),
        cwd: synth_cwd,
        space_id: order.space_id.clone(),
        workspace_id: order.root_workspace_id.clone(),
        auto_relay: false,
        max_hops: 1,
        pinned: false,
        blackboard: String::new(),
        active_goal: String::new(),
        active_goal_since_msg_id: 0,
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: false,
        admin_agent_id: String::new(),
        admin_provider: String::new(),
        admin_model: String::new(),
        admin_effort: String::new(),
        source_kind: String::new(),
        source_session_id: String::new(),
        last_read_msg_id: 0,
        unread_count: 0,
        dissolved_at: None,
        parent_room_id: String::new(),
        parent_msg_id: None,
        huddle_role_key: String::new(),
        huddle_lead_agent_id: String::new(),
        huddle_status: String::new(),
        huddle_context_scope: Default::default(),
        paused: false,
        message_count: 0,
        created_at: order.created_at,
        updated_at: order.updated_at,
        members: Vec::new(),
        admin_agent: None,
        last_message: None,
    };

    let synth_fork_sid = if !order.source_room_id.trim().is_empty() {
        room_repo
            .get_session(&order.source_room_id, &parent_agent.id)
            .ok()
            .map(|s| s.provider_session_id.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let prompt = build_parent_synthesize_prompt(order, stage, &parent_agent, linked_docs, prompt_locale);
    let synth_ctrl = TurnControl::standalone(
        format!("work_synth_{}_{}", order.id, stage.id),
        order.space_id.clone(),
    );
    let mut turn = run_provider_turn_controlled(
        &parent_agent.provider,
        &parent_agent,
        &synth_room,
        &prompt,
        "",
        &synth_fork_sid,
        &[],
        DEFAULT_TIMEOUT_SECS,
        Some(&local_ctx),
        None,
        &synth_ctrl,
    )
    .await;
    if !synth_fork_sid.trim().is_empty()
        && turn.returncode != 0
        && !turn.outcome_unknown
        && !synth_ctrl.was_prompt_sent()
        && turn.error_code == "provider.session_unavailable"
    {
        let fresh_synth_ctrl = TurnControl::standalone(
            format!("work_synth_{}_{}_fresh", order.id, stage.id),
            order.space_id.clone(),
        );
        turn = run_provider_turn_controlled(
            &parent_agent.provider,
            &parent_agent,
            &synth_room,
            &prompt,
            "",
            "",
            &[],
            DEFAULT_TIMEOUT_SECS,
            Some(&local_ctx),
            None,
            &fresh_synth_ctrl,
        )
        .await;
    }

    if turn.text.trim().is_empty()
        && !turn.denied_actions.is_empty()
        && !has_explicit_write_denial(&turn.denied_actions)
    {
        let blocked_list = turn.denied_actions.join(", ");
        let recovery_prompt = build_work_readonly_recovery_prompt(&blocked_list, prompt_locale);
        let synth_rec_ctrl = TurnControl::standalone(
            format!("work_synth_{}_{}_rec", order.id, stage.id),
            order.space_id.clone(),
        );
        turn = run_provider_turn_controlled(
            &parent_agent.provider,
            &parent_agent,
            &synth_room,
            &recovery_prompt,
            &turn.session_id,
            "",
            &[],
            DEFAULT_TIMEOUT_SECS,
            Some(&local_ctx),
            None,
            &synth_rec_ctrl,
        )
        .await;
    }
    let _ = mcp_lease.map(|l| l.finish());

    // Immediately reap the disposable 1-shot synthesis session across any CLI implementing
    // `ProviderAdapter::delete_session`, strictly protecting live room sessions.
    let synth_sid = turn.session_id.trim().to_string();
    if !synth_sid.is_empty() {
        let mut protected = room_repo
            .list_known_provider_session_ids()
            .unwrap_or_default();
        if !synth_fork_sid.is_empty() {
            protected.insert(synth_fork_sid);
        }
        let provider_name = parent_agent.provider.clone();
        let settings_clone = settings.clone();
        let runtime_dir = paths.runtime_dir.clone();
        let _ = tokio::task::spawn_blocking(move || {
            cleanup_ephemeral_provider_session(
                &provider_name,
                &synth_sid,
                &protected,
                &settings_clone,
                Some(runtime_dir.as_path()),
            );
        })
        .await;
    }

    let reply = turn.text.trim();
    if reply.is_empty() {
        fallback_summary.to_string()
    } else {
        reply.to_string()
    }
}

fn build_work_readonly_recovery_prompt(blocked_list: &str, locale: PromptLocale) -> String {
    match locale {
        PromptLocale::ZhCn => format!(
            "【系统纠偏】当前只读任务单元已禁用本地写入与终端命令（{blocked_list}），请勿再次调用命令行。请改用内置只读文件工具或平台 MCP 提供的只读目录/检索工具（或直接基于已掌握的信息），输出完整的中文 Markdown 调研/汇总报告并在末尾附 `[SUMMARY: 不超过35字概括核心结论]`。"
        ),
        PromptLocale::EnUs => format!(
            "[System Recovery] Local write and shell/command tools ({blocked_list}) are disabled in this read-only work unit. Do NOT run shell commands again. Use built-in read-only file tools or the read-only directory/search tools exposed via One Platform MCP (or existing context) to produce the complete Markdown report ending with `[SUMMARY: ≤35 chars]`."
        ),
    }
}

/// Bridge legacy `Arc<AtomicBool>` work-order cancellation flags into a cooperative
/// `tokio_util::sync::CancellationToken` so both `run_provider_turn_controlled` and
/// `verifier::run_shell_command_with_cancel` tear down their isolated process trees promptly.
fn bridge_atomic_cancel(
    cancel: &Arc<AtomicBool>,
) -> (tokio_util::sync::CancellationToken, tokio::task::JoinHandle<()>) {
    let tok = tokio_util::sync::CancellationToken::new();
    let tok_watch = tok.clone();
    let flag = cancel.clone();
    let handle = tokio::spawn(async move {
        if flag.load(Ordering::Relaxed) {
            tok_watch.cancel();
            return;
        }
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(80));
        loop {
            interval.tick().await;
            if flag.load(Ordering::Relaxed) {
                tok_watch.cancel();
                break;
            }
        }
    });
    (tok, handle)
}
