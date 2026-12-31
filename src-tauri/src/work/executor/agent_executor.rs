use futures_util::future::BoxFuture;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{
    Assignment, AttemptResult, Failure, MaterialVersion, Mode, NodeSpec, Observed, OutputOrigin,
    ProviderEnvironment, WaitScope, V1,
};
use crate::sessions::{
    Admission, OpenedSession, SessionManager, TurnClass, TurnEnd, TurnIntent,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;

/// Runtime parameters handed to a concrete `AgentTurnDriver` AFTER `SessionManager` grants a lease
/// and BEFORE `SendPermit` is issued / consumed.
#[derive(Debug, Clone)]
pub struct AgentTurnParams {
    pub space_id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt_id: String,
    pub turn_id: String,
    pub agent_id: String,
    pub is_dynamic_role: bool,
    pub dynamic_role_name: Option<String>,
    pub responsibility: String,
    pub brief: String,
    pub skills: Vec<String>,
    pub inputs_summary: String,
    pub environment: ProviderEnvironment,
}

#[derive(Debug, Clone)]
pub struct AgentTurnOutput {
    pub summary: String,
    pub text: String,
    pub native_session_id: Option<String>,
    pub native_turn_id: Option<String>,
}

/// Pluggable driver executing one actual model/harness turn (implemented by real provider bridge
/// in production and by deterministic mocks in unit/integration tests).
pub trait AgentTurnDriver: Send + Sync {
    fn resolve_environment(&self, ctx: &NodeContext, agent_id: &str) -> AppResult<ProviderEnvironment>;

    fn run_turn(
        self: Arc<Self>,
        params: AgentTurnParams,
        cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>>;
}

/// `NodeExecutor` for `NodeKind::Agent` mediating strictly through `SessionManager` (3.1 / D85 / P0-8).
/// Supports BOTH roster-bound `Assignment::Existing` and workflow/runtime-only `Assignment::Dynamic`
/// without polluting the `agents` table!
pub struct AgentNodeExecutor {
    sessions: SessionManager,
    driver: Arc<dyn AgentTurnDriver>,
}

impl AgentNodeExecutor {
    pub fn new(sessions: SessionManager, driver: Arc<dyn AgentTurnDriver>) -> Self {
        Self { sessions, driver }
    }
}

impl NodeExecutor for AgentNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Agent
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Agent(spec) = &ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_agent_spec"));
            };

            let (agent_id, is_dynamic_role, dynamic_role_name, skills) = match &spec.assignment {
                Assignment::Existing { agent_id } => (agent_id.clone(), false, None, Vec::new()),
                Assignment::Dynamic {
                    role_key,
                    name,
                    skills,
                    ..
                } => (
                    format!("runtime_role:{role_key}"),
                    true,
                    Some(name.clone()),
                    skills.clone(),
                ),
            };

            let env = self.driver.resolve_environment(&ctx, &agent_id)?;
            let turn_id = uid("turn");
            let intent = TurnIntent {
                turn_id: turn_id.clone(),
                request_id: format!("att:{}:g{}", ctx.key.attempt_id, ctx.key.generation),
                space_id: ctx.space_id.clone(),
                owner_kind: "run".to_string(),
                owner_id: ctx.key.run_id.clone(),
                agent_id: agent_id.clone(),
                task_key: Some(format!("run/{}", ctx.key.run_id)),
                attempt: Some(ctx.key.clone()),
                responsibility: spec.responsibility.clone(),
                subject_key: format!("{}:{}", ctx.key.run_id, ctx.node.node_id),
                grant: ctx.authority.clone(),
                environment: env.clone(),
                class: TurnClass::BackgroundWork,
                safe_to_yield: false,
                preferred_mode: None,
                first_ready_at: Some(self.sessions.now_unix_seconds()),
                unblocks: Vec::new(),
            };

            // 1. Acquire exclusive SessionLease through SessionManager
            let mut lease = match self.sessions.acquire(&intent)? {
                Admission::Granted(l) => l,
                Admission::Queued(reason) => {
                    return Ok(NodeOutcome::Waiting(WaitScope::Capacity {
                        v: V1,
                        turn_id,
                        action_id: format!("att:{}:{}", ctx.key.attempt_id, reason.as_str()),
                        wait_seq: 1,
                        ready_at: intent.first_ready_at.unwrap_or(0.0),
                    }));
                }
                Admission::Reconcile(op_id) => {
                    return Ok(NodeOutcome::Waiting(WaitScope::OutcomeUnknown {
                        v: V1,
                        operation_id: op_id,
                    }));
                }
            };

            // 2. Commit strict pre-send handshake & obtain one-shot SendPermit (P0-8)
            let expected_mode = lease.mode.wire_mode();
            let opened = OpenedSession {
                observed_mode: expected_mode,
                provider_scope: lease.provider_scope.clone(),
                native_id: match &lease.mode {
                    crate::sessions::SessionMode::Resume(nid) => Some(nid.clone()),
                    _ => None,
                },
                source_native_id: None,
                handshake_ref: format!("hs:{turn_id}"),
                process: None,
                remote_job_id: None,
            };
            let mut permit = match self.sessions.record_session(&mut lease, &opened) {
                Ok(p) => p,
                Err(err) => {
                    let _ = self.sessions.finish(
                        lease,
                        TurnEnd {
                            confirmed_stopped: true,
                            status: "void".to_string(),
                            native_turn_id: None,
                            end_evidence_ref: Some(err.code.clone()),
                            result_ref: None,
                            extend_expiry_secs: None,
                        },
                    );
                    return Ok(NodeOutcome::Failed(Failure {
                        v: V1,
                        code: err.code,
                        detail: if err.detail.is_empty() { None } else { Some(err.detail) },
                        evidence_ids: Vec::new(),
                    }));
                }
            };

            if !permit.consume() || *ctx.cancelled.borrow() {
                let _ = self.sessions.finish(
                    lease,
                    TurnEnd {
                        confirmed_stopped: true,
                        status: "void".to_string(),
                        native_turn_id: None,
                        end_evidence_ref: Some("cancelled_before_send".to_string()),
                        result_ref: None,
                        extend_expiry_secs: None,
                    },
                );
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "execution.cancelled".to_string(),
                    detail: Some("cancelled before send permit consumption".to_string()),
                    evidence_ids: Vec::new(),
                }));
            }

            // 3. Execute actual model turn outside any DB or SessionCoordinator lock
            let inputs_summary = ctx
                .inputs
                .values
                .iter()
                .map(|(k, v)| format!("{k}={}@{}", v.resource_id, v.version))
                .collect::<Vec<_>>()
                .join(", ");

            let run_res = self
                .driver
                .clone()
                .run_turn(
                    AgentTurnParams {
                        space_id: ctx.space_id.clone(),
                        run_id: ctx.key.run_id.clone(),
                        node_id: ctx.node.node_id.clone(),
                        attempt_id: ctx.key.attempt_id.clone(),
                        turn_id: turn_id.clone(),
                        agent_id,
                        is_dynamic_role,
                        dynamic_role_name,
                        responsibility: spec.responsibility.clone(),
                        brief: spec.brief.clone(),
                        skills,
                        inputs_summary,
                        environment: env,
                    },
                    ctx.cancelled.clone(),
                )
                .await;

            match run_res {
                Ok(out) => {
                    let _ = self.sessions.finish(
                        lease,
                        TurnEnd {
                            confirmed_stopped: true,
                            status: "done".to_string(),
                            native_turn_id: out.native_turn_id.clone(),
                            end_evidence_ref: Some(format!("turn_done:{turn_id}")),
                            result_ref: Some(ctx.key.attempt_id.clone()),
                            extend_expiry_secs: if expected_mode != Mode::Fresh || out.native_session_id.is_some() {
                                Some(86400.0)
                            } else {
                                None
                            },
                        },
                    );
                    let mut outputs = BTreeMap::new();
                    for spec_out in &ctx.node.outputs {
                        outputs.insert(
                            spec_out.name.clone(),
                            MaterialVersion {
                                resource_kind: spec_out.value_type.clone(),
                                resource_id: format!("{}:{}", ctx.node.node_id, spec_out.name),
                                version: format!("g{}:{}", ctx.key.generation, ctx.key.attempt_id),
                                unit_id: None,
                                origin: Some(OutputOrigin {
                                    run_id: ctx.key.run_id.clone(),
                                    node_id: ctx.node.node_id.clone(),
                                    generation: ctx.key.generation,
                                    attempt_id: ctx.key.attempt_id.clone(),
                                    output: spec_out.name.clone(),
                                }),
                                verification_ids: Vec::new(),
                            },
                        );
                    }
                    Ok(NodeOutcome::Completed(AttemptResult {
                        v: V1,
                        outputs,
                        summary: if out.summary.trim().is_empty() {
                            out.text
                        } else {
                            out.summary
                        },
                        evidence_ids: vec![format!("turn:{turn_id}")],
                        route_selection: None,
                    }))
                }
                Err(err) => {
                    let _ = self.sessions.finish(
                        lease,
                        TurnEnd {
                            confirmed_stopped: true,
                            status: "done".to_string(),
                            native_turn_id: None,
                            end_evidence_ref: Some(err.code.clone()),
                            result_ref: None,
                            extend_expiry_secs: None,
                        },
                    );
                    Ok(NodeOutcome::Failed(Failure {
                        v: V1,
                        code: err.code,
                        detail: if err.detail.is_empty() { None } else { Some(err.detail) },
                        evidence_ids: vec![format!("turn:{turn_id}")],
                    }))
                }
            }
        })
    }

    fn reconcile(self: Arc<Self>, probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::Unknown,
                outcome: None,
                proof_refs: vec![probe.operation_id],
            })
        })
    }
}
