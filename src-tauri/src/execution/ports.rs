use futures_util::future::BoxFuture;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::execution::wire::{
    Answer, AttemptResult, ExecutionNode, ExecutionPlan, Failure, GrantSnapshot, Inputs, Observed,
    PauseSource, PlanDecision, RunConfig, RunScope, WaitScope,
};
use crate::shared::error::AppResult;

/// Injectable clock separating persisted wall-clock Unix seconds from monotonic in-process duration.
pub trait Clock: Send + Sync {
    fn unix_seconds(&self) -> f64;
    fn elapsed(&self) -> Duration;
}

/// Default production system clock.
pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn unix_seconds(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptKey {
    pub run_id: String,
    pub node_id: String,
    pub generation: i64,
    pub attempt_id: String,
    pub owner_instance: String,
    pub fence: i64,
}

#[derive(Debug, Clone)]
pub struct NodeContext {
    pub key: AttemptKey,
    pub space_id: String,
    pub node: ExecutionNode,
    pub inputs: Inputs,
    pub authority: GrantSnapshot,
    pub cancelled: tokio::sync::watch::Receiver<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub key: AttemptKey,
    pub operation_id: String,
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeKind {
    Agent,
    Tool,
    Human,
    Task,
    Workflow,
    Condition,
}

impl NodeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Tool => "tool",
            Self::Human => "human",
            Self::Task => "task",
            Self::Workflow => "workflow",
            Self::Condition => "condition",
        }
    }

    pub fn from_spec(spec: &crate::execution::wire::NodeSpec) -> Self {
        match spec {
            crate::execution::wire::NodeSpec::Agent(_) => Self::Agent,
            crate::execution::wire::NodeSpec::Tool(_) => Self::Tool,
            crate::execution::wire::NodeSpec::Human(_) => Self::Human,
            crate::execution::wire::NodeSpec::Task(_) => Self::Task,
            crate::execution::wire::NodeSpec::Workflow(_) => Self::Workflow,
            crate::execution::wire::NodeSpec::Condition(_) => Self::Condition,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanIssue {
    pub node_id: Option<String>,
    pub code: String,
    pub path: String,
    pub related_ids: Vec<String>,
}

pub type Outputs = AttemptResult;
pub type WaitSpec = WaitScope;
pub type ExecutionError = Failure;

#[derive(Debug, Clone)]
pub struct EngineCommand {
    pub request_id: String,
    pub space_id: String,
    pub actor_id: String,
    pub run_id: String,
    pub expected_revision: Option<i64>,
    pub action: EngineAction,
}

#[derive(Debug, Clone)]
pub enum EngineAction {
    SubmitPlan {
        source_kind: String,
        source_id: String,
        plan: ExecutionPlan,
        decision: PlanDecision,
        scope: RunScope,
        inputs: Inputs,
        config: RunConfig,
    },
    UpdatePlan {
        base_version: i64,
        candidate: ExecutionPlan,
        decision: PlanDecision,
    },
    Pause(PauseSource),
    Resume {
        pause_id: String,
    },
    Cancel {
        cause_ref: String,
    },
    AnswerWait {
        wait_id: String,
        answer: Answer,
    },
    ReopenNodes {
        decision_id: String,
        nodes: BTreeSet<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommitReceipt {
    pub request_id: String,
    pub run_id: String,
    pub plan_version: i64,
    pub revision: i64,
    pub affected_nodes: Vec<String>,
    pub wait_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapacityRequest {
    pub turn_id: String,
    pub space_id: String,
    pub agent_id: String,
    pub task_key: Option<String>,
    pub session_id: String,
    pub ready_at: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reservation {
    Held { turn_id: String, fence: i64 },
    Queue { reason: String },
    Check { turn_id: String },
}

pub trait SessionCapacityPort: Send + Sync {
    fn try_reserve(&self, request: &CapacityRequest) -> AppResult<Reservation>;
    fn release(&self, turn_id: &str, fence: i64);
}

pub trait WorkLifecycleHooks: Send + Sync {
    fn record_effects_in_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        command: &EngineCommand,
        receipt: &CommitReceipt,
    ) -> AppResult<()>;
}

/// Business-agnostic observer notified by `ExecutionEngine` AFTER a wave of node attempts
/// commits to SQLite (outside any DB lock). Domain coordinators (Work, Workflow) hook stage
/// settlement, review aggregation, parent synthesis, and UI refresh here without coupling
/// `execution/` to any domain module.
pub trait RunWaveObserver: Send + Sync {
    fn on_wave_settled(
        self: Arc<Self>,
        space_id: String,
        run_id: String,
        source_kind: String,
        source_id: String,
        settled_node_ids: Vec<String>,
        any_failed: bool,
    ) -> BoxFuture<'static, ()>;
}

/// Unified outcome emitted by any `NodeExecutor::execute` call.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeOutcome {
    Completed(Outputs),
    Waiting(WaitSpec),
    Failed(ExecutionError),
}

/// Observation returned by `NodeExecutor::reconcile` when probing an interrupted or in-flight operation.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeObservation {
    pub state: Observed,
    pub outcome: Option<NodeOutcome>,
    pub proof_refs: Vec<String>,
}

/// Generic business-agnostic node execution port registered by `NodeKind`.
pub trait NodeExecutor: Send + Sync {
    fn kind(&self) -> NodeKind;

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>>;

    fn reconcile(
        self: Arc<Self>,
        probe: Probe,
    ) -> BoxFuture<'static, AppResult<NodeObservation>>;
}

/// Open-closed registry mapping `NodeKind` to concrete `NodeExecutor` implementations.
#[derive(Default)]
pub struct ExecutorRegistry {
    executors: BTreeMap<NodeKind, Arc<dyn NodeExecutor>>,
}

impl ExecutorRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, executor: Arc<dyn NodeExecutor>) {
        self.executors.insert(executor.kind(), executor);
    }

    /// Strict registration rejecting duplicate `NodeKind` conflicts (`A113`–`A114`).
    pub fn try_register(&mut self, executor: Arc<dyn NodeExecutor>) -> AppResult<()> {
        let kind = executor.kind();
        if self.executors.contains_key(&kind) {
            return Err(crate::shared::error::AppError::conflict(format!(
                "execution.executor_duplicate_kind:{}",
                kind.as_str()
            )));
        }
        self.executors.insert(kind, executor);
        Ok(())
    }

    pub fn get(&self, kind: NodeKind) -> Option<Arc<dyn NodeExecutor>> {
        self.executors.get(&kind).cloned()
    }

    pub fn registered_kinds(&self) -> BTreeSet<NodeKind> {
        self.executors.keys().copied().collect()
    }
}
