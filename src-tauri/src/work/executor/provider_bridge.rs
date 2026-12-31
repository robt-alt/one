use futures_util::future::BoxFuture;
use rusqlite::{params, OptionalExtension};
use std::sync::{Arc, OnceLock, Weak};

use crate::domain::agent::Agent;
use crate::domain::room::{HuddleContextScope, Room};
use crate::execution::ports::NodeContext;
use crate::execution::wire::{ProviderEnvironment, V1};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::{McpTurnScope, OnePlatformMcpServer};
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    agent_repo::AgentRepo, settings_repo::SettingsRepo, vault_repo::VaultRepo,
    workspace_repo::WorkspaceRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::{default_workspace_dir, AppPaths};
use crate::work::executor::{AgentTurnDriver, AgentTurnOutput, AgentTurnParams};

/// Delegate invoked by `ProductionAgentTurnDriver` when an `ExecutionNode` is bound in
/// `work_node_bindings` (`kind = 'unit'`) to a concrete `work_units` row. Keeps `work/`
/// strictly decoupled from `application/work/unit_runner.rs` (SRP / layered dependency rule).
pub trait BoundWorkUnitRunner: Send + Sync {
    fn run_bound_unit(
        self: Arc<Self>,
        order_id: String,
        unit_id: String,
        run_id: String,
        node_id: String,
        attempt_id: String,
        cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>>;
}

/// Production `AgentTurnDriver` bridging `AgentNodeExecutor` to One's real provider adapters
/// (`claude`, `codex`, `agy`, `qoder`, `ollama`, `builtin`, etc.) as well as bound `WorkUnit`
/// sandbox execution when `(run_id, node_id)` maps to `work_node_bindings(kind = 'unit')`.
/// Works identically for roster-bound Agents AND runtime-only dynamic workflow roles (`D35/D36`)
/// without creating persistent rows in the `agents` table!
pub struct ProductionAgentTurnDriver {
    paths: AppPaths,
    db: Database,
    sidecar: BuiltinSidecarManager,
    runtime_pool: Arc<PersistentRuntimePool>,
    platform_mcp: Option<Weak<OnePlatformMcpServer>>,
    bound_unit_runner: Arc<OnceLock<Weak<dyn BoundWorkUnitRunner>>>,
}

impl ProductionAgentTurnDriver {
    pub fn new(
        paths: AppPaths,
        db: Database,
        sidecar: BuiltinSidecarManager,
        runtime_pool: Arc<PersistentRuntimePool>,
        platform_mcp: Option<Weak<OnePlatformMcpServer>>,
    ) -> Self {
        Self {
            paths,
            db,
            sidecar,
            runtime_pool,
            platform_mcp,
            bound_unit_runner: Arc::new(OnceLock::new()),
        }
    }

    pub fn set_bound_unit_runner(&self, runner: Weak<dyn BoundWorkUnitRunner>) {
        let _ = self.bound_unit_runner.set(runner);
    }

    fn lookup_bound_unit(&self, run_id: &str, node_id: &str) -> Option<(String, String)> {
        let rid = run_id.to_string();
        let nid = node_id.to_string();
        self.db
            .read_snapshot(move |conn| {
                conn.query_row(
                    "SELECT order_id, unit_id
                     FROM work_node_bindings
                     WHERE run_id = ?1 AND node_id = ?2 AND kind = 'unit' AND unit_id IS NOT NULL
                     LIMIT 1",
                    params![rid, nid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(AppError::from)
            })
            .ok()
            .flatten()
    }

    fn lookup_unit_target_cwd(&self, unit_id: &str) -> Option<String> {
        let uid = unit_id.to_string();
        self.db
            .read_snapshot(move |conn| {
                conn.query_row(
                    "SELECT target_cwd FROM work_units WHERE id = ?1",
                    params![uid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(AppError::from)
            })
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
    }

    fn resolve_provider_model_and_cwd(&self, agent_id: &str) -> (String, String, String, String) {
        let default_ws = default_workspace_dir();
        let settings = SettingsRepo::new(self.db.clone())
            .get(&default_ws)
            .ok();
        let fallback_cwd = settings
            .as_ref()
            .map(|s| s.default_workspace.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_ws);

        if !agent_id.starts_with("runtime_role:") {
            if let Ok(Some(ag)) = AgentRepo::new(self.db.clone()).get(agent_id) {
                let cwd = if ag.default_cwd.trim().is_empty() {
                    fallback_cwd
                } else {
                    ag.default_cwd
                };
                return (ag.provider, ag.model, ag.reasoning_effort, cwd);
            }
        }

        // Dynamic runtime role follows global configured default provider/model (D36)
        let provider = settings
            .as_ref()
            .map(|s| s.default_admin_provider.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "builtin".to_string());
        let model = settings
            .as_ref()
            .map(|s| s.default_admin_model.clone())
            .unwrap_or_default();
        let effort = settings
            .as_ref()
            .map(|s| s.default_admin_effort.clone())
            .unwrap_or_default();
        (provider, model, effort, fallback_cwd)
    }
}

impl AgentTurnDriver for ProductionAgentTurnDriver {
    fn resolve_environment(
        &self,
        ctx: &NodeContext,
        agent_id: &str,
    ) -> AppResult<ProviderEnvironment> {
        let (provider, model, effort, default_cwd) = self.resolve_provider_model_and_cwd(agent_id);
        let bound_unit = self.lookup_bound_unit(&ctx.key.run_id, &ctx.node.node_id);
        let cwd = bound_unit
            .as_ref()
            .and_then(|(_, uid)| self.lookup_unit_target_cwd(uid))
            .unwrap_or(default_cwd);
        let sandbox_mode = if bound_unit.is_some() {
            "sandbox".to_string()
        } else {
            "readonly".to_string()
        };
        Ok(ProviderEnvironment {
            v: V1,
            provider_id: provider.clone(),
            account_ref: "local_default".to_string(),
            harness: provider,
            model,
            reasoning_effort: if effort.trim().is_empty() {
                None
            } else {
                Some(effort)
            },
            cwd_identity: cwd,
            sandbox_mode,
            isolation_ref: format!("run:{}", ctx.key.run_id),
            startup_fingerprint: format!("v1:{}:{}", ctx.space_id, agent_id),
        })
    }

    fn run_turn(
        self: Arc<Self>,
        params: AgentTurnParams,
        cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>> {
        Box::pin(async move {
            if *cancelled.borrow() {
                return Err(AppError::conflict("execution.cancelled"));
            }

            // If this execution node is bound to a concrete `work_units` row, delegate directly
            // to the WorkUnit runner (preserving sandbox prep, streaming UI steps, checkpoints,
            // verification, and structured review verdicts under ExecutionEngine scheduling).
            if let Some((order_id, unit_id)) = self.lookup_bound_unit(&params.run_id, &params.node_id)
            {
                if let Some(runner) = self.bound_unit_runner.get().and_then(Weak::upgrade) {
                    return runner
                        .run_bound_unit(
                            order_id,
                            unit_id,
                            params.run_id,
                            params.node_id,
                            params.attempt_id,
                            cancelled,
                        )
                        .await;
                }
            }

            let default_ws = default_workspace_dir();
            let settings = SettingsRepo::new(self.db.clone())
                .get(&default_ws)
                .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&default_ws));
            let (_, _, _, resolved_cwd) = self.resolve_provider_model_and_cwd(&params.agent_id);
            let root_ws_id = WorkspaceRepo::new(self.db.clone())
                .list_in_space(&params.space_id)
                .ok()
                .and_then(|list| list.into_iter().next().map(|w| w.id))
                .unwrap_or_default();

            // Load enabled Skill instructions attached to this dynamic role or agent (One-hosted memory/skills!)
            let mut skill_sections = Vec::new();
            if !params.skills.is_empty() {
                if let Ok(all_skills) = VaultRepo::new(self.db.clone()).list_skills(true) {
                    for sk in all_skills {
                        if sk.enabled
                            && params
                                .skills
                                .iter()
                                .any(|want| want == &sk.id || want.eq_ignore_ascii_case(&sk.name))
                        {
                            skill_sections.push(format!(
                                "### Skill: {}\n{}",
                                sk.name,
                                sk.instructions.trim()
                            ));
                        }
                    }
                }
            }

            let role_header = if params.is_dynamic_role {
                format!(
                    "You are operating as dynamic One runtime role `{}` (responsibility: {}).",
                    params
                        .dynamic_role_name
                        .as_deref()
                        .unwrap_or(&params.agent_id),
                    params.responsibility
                )
            } else {
                format!(
                    "You are agent `{}` executing responsibility `{}`.",
                    params.agent_id, params.responsibility
                )
            };

            let mut prompt_parts = vec![
                role_header,
                format!("## Goal / Instruction\n{}", params.brief.trim()),
            ];
            if !params.inputs_summary.trim().is_empty() {
                prompt_parts.push(format!("## Upstream Inputs\n{}", params.inputs_summary));
            }
            if !skill_sections.is_empty() {
                prompt_parts.push(format!("## Attached Skills\n{}", skill_sections.join("\n\n")));
            }
            let prompt = prompt_parts.join("\n\n");

            // Mount per-turn scoped One Platform MCP so any Harness can discover/invoke authorized plugins
            let mcp_lease = self
                .platform_mcp
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|srv| {
                srv.register_turn(McpTurnScope {
                    turn_key: format!("turn_{}", params.turn_id),
                    owner_instance: "core".to_string(),
                    space_id: params.space_id.clone(),
                    turn_id: params.turn_id.clone(),
                    fence: 1,
                    grant_revision: 1,
                    run_id: params.run_id.clone(),
                    node_id: params.node_id.clone(),
                    attempt_id: params.attempt_id.clone(),
                    generation: 1,
                    agent_id: params.agent_id.clone(),
                    agent_name: params
                        .dynamic_role_name
                        .clone()
                        .unwrap_or_else(|| params.agent_id.clone()),
                    root_workspace_id: root_ws_id.clone(),
                    allow_project_docs: true,
                    ..Default::default()
                })
            });

            let local_ctx = LocalProviderContext {
                sidecar: self.sidecar.clone(),
                runtime_dir: Some(self.paths.runtime_dir.clone()),
                ollama_base_url: settings.ollama_base_url.clone(),
                builtin_default_model: settings.builtin_model_id.clone(),
                acp_agents: settings.acp_agents.clone(),
                provider_configs: settings.provider_configs.clone(),
                json_schema: None,
                platform_mcp: mcp_lease.as_ref().map(|l| l.mount().clone()),
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: Some(self.runtime_pool.clone()),
                persistent_slot_key: None,
            };

            let existing_agent = if !params.is_dynamic_role {
                AgentRepo::new(self.db.clone())
                    .get(&params.agent_id)
                    .ok()
                    .flatten()
            } else {
                None
            };
            let runtime_agent = existing_agent.unwrap_or_else(|| Agent {
                id: params.agent_id.clone(),
                name: params
                    .dynamic_role_name
                    .clone()
                    .unwrap_or_else(|| params.agent_id.clone()),
                title: params.responsibility.clone(),
                personality: String::new(),
                avatar_emoji: "🤖".to_string(),
                avatar_color: "#1456f0".to_string(),
                provider: params.environment.provider_id.clone(),
                model: params.environment.model.clone(),
                reasoning_effort: params
                    .environment
                    .reasoning_effort
                    .clone()
                    .unwrap_or_default(),
                role_prompt: String::new(),
                default_cwd: resolved_cwd.clone(),
                sandbox_mode: params.environment.sandbox_mode.clone(),
                enabled_skills: params.skills.clone(),
                node_id: String::new(),
                ephemeral_order_id: String::new(),
                max_parallel_tasks: None,
                created_at: 0.0,
                updated_at: 0.0,
            });
            let synthetic_room = Room {
                id: format!("exec_{}", params.run_id),
                name: format!("Execution {}", params.run_id),
                kind: "execution".to_string(),
                chat_mode: "chief".to_string(),
                cwd: resolved_cwd,
                auto_relay: false,
                max_hops: 1,
                blackboard: String::new(),
                active_goal: String::new(),
                active_goal_since_msg_id: 0,
                user_nickname: "User".to_string(),
                avatar_emoji: "⚡".to_string(),
                avatar_color: "#1456f0".to_string(),
                avatar_url: String::new(),
                admin_enabled: false,
                admin_agent_id: String::new(),
                admin_agent: None,
                admin_provider: String::new(),
                admin_model: String::new(),
                admin_effort: String::new(),
                source_kind: "execution".to_string(),
                source_session_id: String::new(),
                space_id: params.space_id.clone(),
                workspace_id: root_ws_id,
                pinned: false,
                paused: false,
                last_read_msg_id: 0,
                unread_count: 0,
                dissolved_at: None,
                parent_room_id: String::new(),
                parent_msg_id: None,
                huddle_role_key: String::new(),
                huddle_lead_agent_id: String::new(),
                huddle_status: String::new(),
                huddle_context_scope: HuddleContextScope::default(),
                created_at: 0.0,
                updated_at: 0.0,
                members: Vec::new(),
                message_count: 0,
                last_message: None,
            };

            let cancel_tok = tokio_util::sync::CancellationToken::new();
            let cancel_tok_watch = cancel_tok.clone();
            let mut cancel_rx = cancelled;
            let cancel_bridge = tokio::spawn(async move {
                if *cancel_rx.borrow() {
                    cancel_tok_watch.cancel();
                    return;
                }
                while cancel_rx.changed().await.is_ok() {
                    if *cancel_rx.borrow() {
                        cancel_tok_watch.cancel();
                        break;
                    }
                }
            });
            let turn_ctrl = TurnControl::new(
                params.turn_id.clone(),
                params.space_id.clone(),
                cancel_tok,
            )
            .with_mcp_scope_turn_id(format!("turn_{}", params.turn_id));

            let turn_res = run_provider_turn_controlled(
                &params.environment.provider_id,
                &runtime_agent,
                &synthetic_room,
                &prompt,
                "",
                "",
                &[],
                180,
                Some(&local_ctx),
                None,
                &turn_ctrl,
            )
            .await;
            cancel_bridge.abort();
            if let Some(lease) = mcp_lease {
                let _ = lease.finish();
            }

            if turn_res.returncode == 0 && turn_res.error.trim().is_empty() {
                let summary_line = turn_res
                    .text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("Completed")
                    .chars()
                    .take(160)
                    .collect::<String>();
                Ok(AgentTurnOutput {
                    summary: summary_line,
                    text: turn_res.text,
                    native_session_id: if turn_res.session_id.trim().is_empty() {
                        None
                    } else {
                        Some(turn_res.session_id)
                    },
                    native_turn_id: (!turn_res.native_turn_id.trim().is_empty())
                        .then_some(turn_res.native_turn_id),
                })
            } else {
                Err(AppError::with_detail(
                    "execution.agent_turn_failed",
                    if turn_res.error.trim().is_empty() {
                        format!("provider turn exited with code {}", turn_res.returncode)
                    } else {
                        turn_res.error
                    },
                ))
            }
        })
    }
}
