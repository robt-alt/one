use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::domain::{activity::ExecutionStep, usage::TurnUsage};

/// Strictly deserialize controlled JSON from raw bytes:
/// 1. First pass recursively rejects duplicate keys in any object (including nested maps).
/// 2. Second pass deserializes into target type with `#[serde(deny_unknown_fields)]` and
///    empty-struct internally-tagged variants so unknown fields are never silently ignored.
pub fn decode_strict<T: serde::de::DeserializeOwned>(raw: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice::<UniqueKeys>(raw)?;
    serde_json::from_slice(raw)
}

pub fn decode_strict_str<T: serde::de::DeserializeOwned>(raw: &str) -> serde_json::Result<T> {
    decode_strict(raw.as_bytes())
}

pub fn encode_strict<T: Serialize>(value: &T) -> serde_json::Result<String> {
    serde_json::to_string(value)
}

struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(UniqueKeys)
    }
}

impl<'de> serde::de::Visitor<'de> for UniqueKeys {
    type Value = Self;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON with unique object keys")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key) {
                return Err(serde::de::Error::custom("duplicate JSON key"));
            }
            map.next_value::<UniqueKeys>()?;
        }
        Ok(self)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<UniqueKeys>()?.is_some() {}
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
}

/// Format version marker strictly equal to integer `1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct V1;

impl TryFrom<u32> for V1 {
    type Error = &'static str;
    fn try_from(version: u32) -> Result<Self, Self::Error> {
        match version {
            1 => Ok(V1),
            _ => Err("unsupported format version"),
        }
    }
}

impl From<V1> for u32 {
    fn from(_: V1) -> Self {
        1
    }
}

/// ExecutionPlan wire format version (`1` for P0 v1 plans, `2` for P3 D82 conditional/nested plans).
/// V2 readers maintain 100% backwards compatibility with all persisted V1 plans (`A259`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub enum PlanFormatVersion {
    #[default]
    V1 = 1,
    V2 = 2,
}

impl TryFrom<u32> for PlanFormatVersion {
    type Error = &'static str;
    fn try_from(version: u32) -> Result<Self, Self::Error> {
        match version {
            1 => Ok(Self::V1),
            2 => Ok(Self::V2),
            _ => Err("unsupported plan format version"),
        }
    }
}

impl From<PlanFormatVersion> for u32 {
    fn from(v: PlanFormatVersion) -> Self {
        match v {
            PlanFormatVersion::V1 => 1,
            PlanFormatVersion::V2 => 2,
        }
    }
}

impl From<V1> for PlanFormatVersion {
    fn from(_: V1) -> Self {
        Self::V1
    }
}

// ============================================================================
// 2. Plan & Materials
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPlan {
    pub format_version: PlanFormatVersion,
    pub nodes: Vec<ExecutionNode>,
    pub required_outputs: BTreeMap<String, InputRef>,
    /// Optional v2 terminal completion requirements (D82: used when a conditional/parallel group
    /// has no trailing join node so run completion still verifies the selected route's exits).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub completion_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionNode {
    pub node_id: String,
    pub title: String,
    pub prerequisites: Vec<Requirement>,
    pub inputs: BTreeMap<String, InputRef>,
    pub outputs: Vec<OutputSpec>,
    pub spec: NodeSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum InputRef {
    Initial {
        input_key: String,
    },
    Upstream {
        node_id: String,
        output: String,
    },
    /// D82 v2 route-selected join input: resolves only the active branch selected by `condition_id`.
    ByRoute {
        condition_id: String,
        cases: BTreeMap<String, Box<InputRef>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSpec {
    pub name: String,
    pub value_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Requirement {
    Succeeded {
        node_id: String,
    },
    Ended {
        node_id: String,
    },
    Approved {
        node_id: String,
        material_scope: Vec<String>,
    },
    /// D82 v2 conditional branch guard: node runs ONLY if `condition_id` selects `route_id`;
    /// otherwise the engine marks this node (and nested descendants) `skipped`.
    ConditionRoute {
        condition_id: String,
        route_id: String,
    },
    /// D82 v2 conditional join requirement: once `condition_id` selects `route_id`, ONLY
    /// `cases[route_id]` must be satisfied; unselected branches are excluded from the join.
    SelectedRequirements {
        condition_id: String,
        cases: BTreeMap<String, Vec<Requirement>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "config", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeSpec {
    Agent(AgentSpec),
    Tool(ToolSpec),
    Human(HumanSpec),
    Task(TaskSpec),
    Workflow(WorkflowSpec),
    Condition(ConditionSpec),
}

impl NodeSpec {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Agent(_) => "agent",
            Self::Tool(_) => "tool",
            Self::Human(_) => "human",
            Self::Task(_) => "task",
            Self::Workflow(_) => "workflow",
            Self::Condition(_) => "condition",
        }
    }
}

/// Evaluation mode for a standalone `NodeSpec::Condition` node (D82 / A261).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionMode {
    FixedRule,
    AiSemantic,
}

/// Restricted deterministic comparison operators for `ConditionMode::FixedRule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOp {
    Eq,
    Ne,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Gt,
    Gte,
    Lt,
    Lte,
    Exists,
    NotExists,
    MatchesRegex,
}

/// Typed literal value used inside validated deterministic condition rules (strict `Eq` + round-trip).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleValue {
    Text(String),
    Integer(i64),
    Decimal(String),
    Bool(bool),
}

/// Restricted deterministic rule AST validated at save/compile time (zero arbitrary code eval).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConditionRuleExpr {
    Predicate {
        input: String,
        op: RuleOp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<RuleValue>,
    },
    All {
        rules: Vec<ConditionRuleExpr>,
    },
    Any {
        rules: Vec<ConditionRuleExpr>,
    },
    Not {
        rule: Box<ConditionRuleExpr>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionRouteSpec {
    pub route_id: String,
    pub label: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<ConditionRuleExpr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criterion: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionSpec {
    pub mode: ConditionMode,
    pub routes: Vec<ConditionRouteSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluator_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluator_harness: Option<String>,
}

/// Persisted route decision recorded on a `Condition` attempt's `AttemptResult` (D82 / A260 / A261).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSelection {
    pub route_id: String,
    pub label: String,
    pub mode: ConditionMode,
    #[serde(default)]
    pub matched_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSpec {
    pub assignment: Assignment,
    pub responsibility: String,
    pub brief: String,
    pub material_scope: Vec<String>,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assignment {
    Existing {
        agent_id: String,
    },
    Dynamic {
        role_key: String,
        name: String,
        specialty: String,
        template_id: Option<String>,
        extra_prompt: Option<String>,
        skills: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSpec {
    pub capability_id: String,
    pub operation: String,
    pub contract_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanSpec {
    pub purpose: Purpose,
    pub assignee: String,
    pub actions: Vec<String>,
    pub material_scope: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Decision,
    Acceptance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpec {
    pub assignment_key: String,
    pub deliverable: String,
    pub completion: Completion,
    pub required_outputs: BTreeMap<String, VersionChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completion {
    Ended,
    Delivered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSpec {
    pub workflow_id: String,
    pub version: VersionChoice,
    pub required_outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VersionChoice {
    Effective {},
    Fixed { version: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDecision {
    pub v: V1,
    pub actor_id: String,
    pub source_ref: String,
    pub reason: String,
    pub changed_nodes: Vec<String>,
    pub invalidated_nodes: Vec<String>,
    pub retained_attempts: BTreeMap<String, String>,
    pub approval_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputOrigin {
    pub run_id: String,
    pub node_id: String,
    pub generation: i64,
    pub attempt_id: String,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialVersion {
    pub resource_kind: String,
    pub resource_id: String,
    pub version: String,
    pub unit_id: Option<String>,
    pub origin: Option<OutputOrigin>,
    pub verification_ids: Vec<String>,
}

pub type Materials = BTreeMap<String, MaterialVersion>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inputs {
    pub v: V1,
    pub values: Materials,
    pub initial_values: Option<BTreeMap<String, InitialValue>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case", deny_unknown_fields)]
pub enum InitialValue {
    Text(String),
    Number(f64),
    Flag(bool),
}

// ============================================================================
// 3. Runtime, Attempts & Waits
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepDetails {
    pub v: V1,
    pub source_version: u32,
    pub target_version: u32,
    pub counts: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandResult {
    Committed {
        v: V1,
        business_id: String,
        revision: i64,
        decision_id: Option<String>,
        run_id: Option<String>,
        operation_ids: Vec<String>,
    },
    Proposal {
        v: V1,
        proposal_id: String,
        room_id: String,
        source_msg_id: i64,
        topic_key: String,
        proposal_ref: String,
        proposed_at: f64,
    },
    Rejected {
        v: V1,
        proposal_id: String,
        room_id: String,
        answer_msg_id: i64,
        topic_key: String,
        reason: Option<String>,
        decided_at: f64,
    },
    Deleted {
        v: V1,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunScope {
    pub v: V1,
    pub start_nodes: Vec<String>,
    pub end_nodes: Vec<String>,
    pub allowed_nodes: BTreeSet<String>,
    pub replacements: Materials,
    pub approval_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunConfig {
    pub v: V1,
    pub recovery: Recovery,
    pub workflow: Option<WorkflowSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_total_reopens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_repairs_per_run: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    pub source: ConfigSource,
    pub mode: RecoveryMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Global,
    Workflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryMode {
    SmartAuto,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSettings {
    pub definition_version: i64,
    pub source: ConfigSource,
    pub harness: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunResult {
    pub v: V1,
    pub outputs: Materials,
    pub decision_refs: Vec<String>,
    pub failure: Option<Failure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseSource {
    pub v: V1,
    pub pause_id: String,
    pub target: PauseTarget,
    pub mode: PauseMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PauseTarget {
    Order { order_id: String },
    Run { run_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseMode {
    Graceful,
    Immediate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeReason {
    Ready {
        v: V1,
        dispatch_boot: String,
        action_id: String,
    },
    Blocked {
        v: V1,
        code: String,
        source_ids: Vec<String>,
    },
    DependencyFailed {
        v: V1,
        root_node_id: String,
        required_version: Option<String>,
    },
    Skipped {
        v: V1,
        decision_id: String,
    },
    /// D82 v2 automatic branch skip recorded on every unselected downstream node (`02#routing-runtime`).
    BranchUnselected {
        v: V1,
        condition_id: String,
        condition_attempt_id: String,
        selected_route_id: String,
        node_route_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub started_at: f64,
    pub process_group: Option<i64>,
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WriteTarget {
    Directory {
        root_id: String,
        parent_identity: String,
        relative_path: String,
        existing_identity: Option<String>,
    },
    Git {
        common_dir_id: String,
        full_ref: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    pub v: V1,
    pub agent_id: Option<String>,
    pub workspace_id: Option<String>,
    pub sandbox_id: Option<String>,
    pub session_ref_ids: Vec<String>,
    pub write_targets: Vec<WriteTarget>,
    pub processes: Vec<ProcessIdentity>,
    pub environment_ref: Option<String>,
}

impl Resources {
    pub fn empty() -> Self {
        Self {
            v: V1,
            agent_id: None,
            workspace_id: None,
            sandbox_id: None,
            session_ref_ids: Vec::new(),
            write_targets: Vec::new(),
            processes: Vec::new(),
            environment_ref: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    pub v: V1,
    pub summary: String,
    pub activity_refs: Vec<String>,
    pub last_event_at: f64,
    pub stage: Option<ProgressStage>,
    pub steps: Option<Vec<ExecutionStep>>,
    pub turn_id: Option<String>,
}

impl Progress {
    pub fn initial(claimed_at: f64) -> Self {
        Self {
            v: V1,
            summary: String::new(),
            activity_refs: Vec::new(),
            last_event_at: claimed_at,
            stage: None,
            steps: None,
            turn_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressStage {
    Preparing,
    Executing,
    Verifying,
    Repairing,
    Reporting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptResult {
    pub v: V1,
    pub outputs: Materials,
    pub summary: String,
    pub evidence_ids: Vec<String>,
    /// Populated exclusively by `NodeSpec::Condition` attempts upon valid route selection (D82).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_selection: Option<RouteSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub v: V1,
    pub code: String,
    pub detail: Option<String>,
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Evidence {
    CheckpointIntent {
        v: V1,
        checkpoint_id: String,
        unit_id: String,
        prior_checkpoint_id: Option<String>,
        generation: i64,
        fence: i64,
    },
    TurnIntent {
        v: V1,
        turn_id: String,
        agent_id: String,
        ready_at: f64,
        verification_id: Option<String>,
    },
    Observation {
        v: V1,
        operation_id: String,
        state: Observed,
        proof_refs: Vec<String>,
    },
    Report {
        v: V1,
        generation: i64,
        fence: i64,
        result: Report,
    },
    Imported {
        v: V1,
        source_ref: String,
        legacy_retry_count: Option<i64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observed {
    NotIssued,
    InFlight,
    Succeeded,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case", deny_unknown_fields)]
pub enum Report {
    Completed(AttemptResult),
    Waiting(WaitScope),
    Failed(Failure),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interruption {
    pub owner_instance: String,
    pub action_id: String,
    pub node_id: String,
    pub generation: i64,
    pub attempt_id: Option<String>,
    pub fence: Option<i64>,
    pub operation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WaitScope {
    Approval {
        v: V1,
        purpose: Purpose,
        actor_ids: Vec<String>,
        actions: Vec<String>,
        node_ids: Vec<String>,
        materials: Materials,
        round_id: Option<String>,
        material_set_id: Option<String>,
    },
    Capacity {
        v: V1,
        turn_id: String,
        action_id: String,
        wait_seq: i64,
        ready_at: f64,
    },
    Interrupted {
        v: V1,
        plan_version: i64,
        sources: Vec<Interruption>,
        actions: Vec<String>,
    },
    Retry {
        v: V1,
        failed_attempt_id: String,
        decision_id: String,
        wait_seq: i64,
    },
    ResourceBusy {
        v: V1,
        targets: Vec<WriteTarget>,
    },
    OutcomeUnknown {
        v: V1,
        operation_id: String,
    },
    Dependency {
        v: V1,
        required: Vec<InputRef>,
        source_ids: Vec<String>,
    },
    PlanInvalid {
        v: V1,
        issue_codes: Vec<String>,
        node_ids: Vec<String>,
    },
    MissingExecutor {
        v: V1,
        node_id: String,
        executor_kind: String,
        format_version: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub v: V1,
    pub actor_id: String,
    pub request_id: String,
    pub action: String,
    pub revision: i64,
    pub materials: Materials,
    pub feedback: Option<String>,
    pub decision_id: Option<String>,
    pub material_set_id: Option<String>,
}

// ============================================================================
// 4. Operations & Receipts
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Fresh,
    Resume,
    Fork,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OperationInput {
    ProviderTurn {
        v: V1,
        agent_id: String,
        session_id: String,
        ref_rev: i64,
        mode: Mode,
        fence: i64,
        task_key: Option<String>,
        fork_source_id: Option<String>,
    },
    ReplyRequest {
        v: V1,
        message_id: i64,
        turn_id: String,
        ready_at: f64,
        context_refs: Vec<String>,
    },
    RoomReporting {
        v: V1,
        order_id: String,
        decision_id: String,
        purpose: String,
        outputs: Materials,
    },
    GroupHandoff {
        v: V1,
        room_id: String,
        conclusion_msg_id: i64,
        ready_at: f64,
    },
    Deliver {
        v: V1,
        decision_id: String,
        order_id: String,
        unit_id: Option<String>,
        checkpoint_id: Option<String>,
        output: MaterialVersion,
        content_digest: String,
        driver_id: String,
        options_ref: Option<String>,
        options: Option<FrozenOptions>,
        destination: Destination,
        expected_base: Baseline,
        previous_operation_id: Option<String>,
    },
    Interrupt {
        v: V1,
        owner_instance: String,
        attempt_id: Option<String>,
        turn_id: Option<String>,
        fence: i64,
        cause_ref: String,
    },
    RestoreCheckpoint {
        v: V1,
        order_id: String,
        unit_id: String,
        checkpoint_id: String,
        generation: i64,
        prior_materials: Materials,
        target_ref: String,
    },
    StartChild {
        v: V1,
        parent_run_id: String,
        node_id: String,
        generation: i64,
        plan_version: i64,
        requirements: Vec<StartRequirement>,
        inputs: Materials,
    },
    Cleanup {
        v: V1,
        resource_id: String,
        revision: i64,
        evidence_refs: Vec<String>,
    },
    Notify {
        v: V1,
        event_id: String,
        purpose: String,
        payload_ref: String,
    },
    ExternalWrite {
        v: V1,
        action: String,
        connection_ref: String,
        request_ref: String,
        request_version: String,
        approval_ref: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenOptions {
    pub mode: String,
    pub commit_message: String,
    pub apply_deletes: bool,
    pub cleanup_sandbox: bool,
    pub target_subdir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Baseline {
    Absent {},
    Existing { version: String },
    NotApplicable {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    pub relative_path: String,
    pub expected_base: Baseline,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Destination {
    Git {
        reference: WriteTarget,
        worktree: Option<WriteTarget>,
        commit: String,
    },
    Files {
        directory: WriteTarget,
        manifest: Vec<FileChange>,
    },
    Document {
        document_id: String,
    },
    Room {
        room_id: String,
    },
    Human {
        recipient_id: String,
    },
    External {
        connection_ref: String,
        destination_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OperationReceipt {
    ProviderTurn {
        v: V1,
        mode: Mode,
        handshake_ref: String,
        native_turn_id: Option<String>,
        process: Option<ProcessIdentity>,
        remote_job_id: Option<String>,
        accepted_at: Option<f64>,
        end_evidence_ref: Option<String>,
        usage: Option<TurnUsage>,
        result_ref: Option<String>,
    },
    ReplyRequest {
        v: V1,
        turn_id: String,
        reply_message_id: Option<i64>,
    },
    RoomReporting {
        v: V1,
        order_id: String,
        room_id: String,
        conclusion_msg_id: i64,
        document: Option<MaterialVersion>,
        handoff_key: Option<String>,
    },
    GroupHandoff {
        v: V1,
        conclusion_msg_id: i64,
        routing_request_id: String,
        turn_id: Option<String>,
        outcome: Option<String>,
    },
    Deliver {
        v: V1,
        proof: DeliveryProof,
        verified_at: f64,
    },
    Interrupt {
        v: V1,
        stopped_at: f64,
        proof_ref: String,
    },
    RestoreCheckpoint {
        v: V1,
        new_checkpoint_id: String,
        digest: String,
        proof_ref: String,
    },
    StartChild {
        v: V1,
        child_id: String,
        run_id: Option<String>,
    },
    Cleanup {
        v: V1,
        resource_id: String,
        revision: i64,
        proof_ref: String,
    },
    Notify {
        v: V1,
        event_id: String,
        receipt_id: String,
    },
    ExternalWrite {
        v: V1,
        remote_operation_id: String,
        proof_ref: String,
        verified_at: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeliveryProof {
    Git {
        reference: WriteTarget,
        delivered_commit: String,
        observed_head: String,
        ancestry_proof: String,
        worktree_proof: Option<String>,
    },
    Files {
        applied: BTreeMap<String, String>,
        outstanding: Vec<String>,
    },
    Document {
        document_id: String,
        version: String,
        receipt_id: String,
    },
    Room {
        room_id: String,
        conclusion_msg_id: i64,
    },
    Human {
        actor_id: String,
        decision_id: String,
        version: String,
        submitted_at: f64,
    },
    External {
        receipt_id: String,
        version: String,
    },
}

// ============================================================================
// 5. Child Bindings, Review & Migration
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub format_version: V1,
    pub plan_version: i64,
    pub start_requirements: Vec<StartRequirement>,
    pub stage_id: Option<String>,
    pub decision_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequirement {
    pub node_id: String,
    pub choice: VersionChoice,
    pub kind: RequirementKind,
    pub output: Option<String>,
    pub material_scope: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementKind {
    Succeeded,
    Ended,
    Approved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewRound {
    pub id: String,
    pub stage_id: String,
    pub required_reviewers: BTreeSet<String>,
    pub materials: Materials,
    pub affected_reviews: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewMaterials {
    pub v: V1,
    pub materials: Materials,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawTargets {
    pub v: V1,
    pub scope: TargetKind,
    pub raw: serde_json::Value,
    pub replaces_source_ref: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    WholeStage,
    Units,
    Unspecified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DecisionContext {
    UnboundReview {
        v: V1,
        source_ref: String,
        raw_text: String,
    },
    Migration {
        v: V1,
        source_key: String,
        units: Vec<LegacyUnit>,
    },
    ReviewOpened {
        v: V1,
        round: ReviewRound,
    },
    AutoReopen {
        v: V1,
        decision_ref: String,
        basis_ref: String,
        affected_nodes: BTreeSet<String>,
        materials: Materials,
    },
    Review {
        v: V1,
        round_id: String,
        report_refs: Vec<String>,
        materials: Materials,
    },
    Action {
        v: V1,
        action: String,
        source_ref: String,
        wait_id: Option<String>,
        affected_nodes: Vec<String>,
        materials: Materials,
        evidence_refs: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DecisionResult {
    UnboundReview {
        v: V1,
        source_ref: String,
        linked_review_id: Option<String>,
    },
    Migration {
        v: V1,
        source_key: String,
        counts: MigrationCounts,
    },
    ReviewOpened {
        v: V1,
        round_id: String,
    },
    AutoReopen {
        v: V1,
        generations: BTreeMap<String, i64>,
    },
    Review {
        v: V1,
        decision: ReviewDecision,
    },
    Action {
        v: V1,
        action: String,
        outcome: String,
        target_ids: Vec<String>,
        operation_ids: Vec<String>,
        wait_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewDecision {
    pub decision_key: String,
    pub action: ReviewAction,
    pub rework_units: BTreeSet<String>,
    pub reopen_reviews: BTreeSet<String>,
    pub keep: Materials,
    pub charge_rework: bool,
    pub history_only: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewAction {
    Collect,
    HistoryOnly,
    Advance(StageAdvance),
    BlockedUpstream { role: String },
    AwaitHandoff,
    RequireDecision { reason: String },
    Rework,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "stage_index", rename_all = "snake_case", deny_unknown_fields)]
pub enum StageAdvance {
    AdvanceToStage(usize),
    PauseForStageGate(usize),
    ReadyToDeliver,
    AutoDeliver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyUnit {
    pub unit_id: String,
    pub stage_id: String,
    pub title: String,
    pub brief_override: String,
    pub agent_id: String,
    pub provider_session_id: String,
    pub status: String,
    pub retry_count: i64,
    pub summary: String,
    pub error: String,
    pub activity_steps_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrationCounts {
    pub v: V1,
    pub objects: BTreeMap<String, ObjectCount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectCount {
    pub source: i64,
    pub imported: i64,
    pub unresolved: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrationIssue {
    pub v: V1,
    pub object_kind: String,
    pub object_id: String,
    pub field: String,
    pub code: String,
    pub evidence_refs: Vec<String>,
}

// ============================================================================
// 6. Session Environment & Grant Snapshot
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEnvironment {
    pub v: V1,
    pub provider_id: String,
    pub account_ref: String,
    pub harness: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub cwd_identity: String,
    pub sandbox_mode: String,
    pub isolation_ref: String,
    pub startup_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantSnapshot {
    pub v: V1,
    pub actor_id: String,
    pub grant_revision: i64,
    pub grant_refs: Vec<String>,
    pub capability_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub materials: Materials,
    pub visible_history_refs: Vec<String>,
}

// ============================================================================
// 7. Snapshot & Delta Sync Wire Types (2.2 & 4.2)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkSnapshot<T> {
    pub space_id: String,
    pub snapshot_revision: i64,
    pub orders: Vec<T>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkDelta<T> {
    pub space_id: String,
    pub snapshot_revision: i64,
    pub orders: Vec<T>,
    pub removed: Vec<OrderRemoval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRemoval {
    pub order_id: String,
    pub order_revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkExecutionSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_version: Option<i64>,
    pub revision: i64,
    pub snapshot_revision: i64,
    pub order_revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ExecutionStatus>,
    pub active_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoverySummary>,
    pub pause_sources: Vec<PauseSummary>,
    pub waits: Vec<WaitSummary>,
    pub available_actions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    Queued,
    Running,
    Waiting,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverySummary {
    pub mode: RecoveryMode,
    pub source: RecoverySource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoverySource {
    Global,
    Workflow,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseSummary {
    pub pause_id: String,
    pub target: PauseTarget,
    pub mode: PauseMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitSummary {
    pub wait_id: String,
    pub reason: String,
    pub actions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_order_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material_set_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_output: Option<String>,
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
