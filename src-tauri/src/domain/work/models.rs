use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::domain::activity::ExecutionStep;
use crate::domain::orchestration::directives::WorkSubtaskSpec;
use crate::domain::work::planner::DynamicSpawnSpec;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EffectLevel {
    /// R0: Pure read-only exploration, search, analysis, or review with zero side effects.
    #[serde(rename = "read", alias = "readonly", alias = "read_only")]
    ReadOnly,
    /// W1: Purely additive new outputs (new files/folder only; never mutates existing assets).
    #[serde(rename = "additive", alias = "add")]
    Additive,
    /// W2: Local environment/process or external tool/MCP action (no worktree, no merge delivery).
    #[serde(rename = "action", alias = "tool_action")]
    Action,
    /// W3: Modifies or overwrites existing local project files/code (sandbox/snapshot + delivery gate).
    #[default]
    #[serde(rename = "mutate", alias = "write", alias = "mutating", alias = "sandbox")]
    Mutating,
}

impl EffectLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "read",
            Self::Additive => "additive",
            Self::Action => "action",
            Self::Mutating => "mutate",
        }
    }

    /// Parse an explicit wire token into `EffectLevel`; returns `None` when omitted or unknown.
    pub fn parse_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" | "readonly" | "read_only" => Some(Self::ReadOnly),
            "additive" | "add" | "new_output" => Some(Self::Additive),
            "action" | "tool_action" | "direct" | "direct_action" => Some(Self::Action),
            "mutate" | "mutating" | "write" | "sandbox" => Some(Self::Mutating),
            _ => None,
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        Self::parse_opt(raw).unwrap_or(Self::Mutating)
    }

    /// True for W1/W2 direct execution modes that bypass git worktree isolation & merge delivery.
    pub fn is_direct_execution(&self) -> bool {
        matches!(self, Self::Additive | Self::Action)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationMode {
    #[default]
    Sandbox,
    InPlace,
}

impl IsolationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sandbox => "sandbox",
            Self::InPlace => "in_place",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "in_place" | "local" => Self::InPlace,
            _ => Self::Sandbox,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    #[default]
    GateStartAndDeliver,
    PerStage,
    Supervised,
    SandboxAuto,
    FullAuto,
}

impl ApprovalPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GateStartAndDeliver => "gate_start_and_deliver",
            Self::PerStage => "per_stage",
            Self::Supervised => "supervised",
            Self::SandboxAuto => "sandbox_auto",
            Self::FullAuto => "full_auto",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "per_stage" => Self::PerStage,
            "supervised" => Self::Supervised,
            "sandbox_auto" => Self::SandboxAuto,
            "full_auto" => Self::FullAuto,
            _ => Self::GateStartAndDeliver,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkOrderStatus {
    #[default]
    PendingApproval,
    Running,
    Paused,
    AwaitingStageGate,
    AwaitingReview,
    AwaitingRework,
    ReadyToDeliver,
    Delivered,
    Cancelled,
    Failed,
}

impl WorkOrderStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PendingApproval => "pending_approval",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::AwaitingStageGate => "awaiting_stage_gate",
            Self::AwaitingReview => "awaiting_review",
            Self::AwaitingRework => "awaiting_rework",
            Self::ReadyToDeliver => "ready_to_deliver",
            Self::Delivered => "delivered",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "awaiting_stage_gate" => Self::AwaitingStageGate,
            "awaiting_review" => Self::AwaitingReview,
            "awaiting_rework" => Self::AwaitingRework,
            "ready_to_deliver" => Self::ReadyToDeliver,
            "delivered" => Self::Delivered,
            "cancelled" => Self::Cancelled,
            "failed" => Self::Failed,
            _ => Self::PendingApproval,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkStageKind {
    #[default]
    Produce,
    Review,
}

impl WorkStageKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Produce => "produce",
            Self::Review => "review",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "review" => Self::Review,
            _ => Self::Produce,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkStageStatus {
    Pending,
    Running,
    Synthesizing,
    AwaitingGate,
    Completed,
    ChangesRequested,
    Failed,
}

impl WorkStageStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Synthesizing => "synthesizing",
            Self::AwaitingGate => "awaiting_gate",
            Self::Completed => "completed",
            Self::ChangesRequested => "changes_requested",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "synthesizing" => Self::Synthesizing,
            "awaiting_gate" => Self::AwaitingGate,
            "completed" => Self::Completed,
            "changes_requested" => Self::ChangesRequested,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkUnitStatus {
    Pending,
    Preparing,
    Running,
    Verifying,
    Completed,
    ChangesRequested,
    Failed,
    Cancelled,
    Delivered,
}

impl WorkUnitStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Preparing => "preparing",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
            Self::ChangesRequested => "changes_requested",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Delivered => "delivered",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "preparing" => Self::Preparing,
            "running" => Self::Running,
            "verifying" => Self::Verifying,
            "completed" => Self::Completed,
            "changes_requested" => Self::ChangesRequested,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "delivered" => Self::Delivered,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkArtifact {
    pub id: i64,
    pub unit_id: String,
    pub checkpoint_id: String,
    pub relative_path: String,
    /// `"added"` | `"modified"` | `"deleted"`
    pub change_kind: String,
    /// `"code"` | `"image"` | `"markdown"` | `"binary"` | `"other"`
    pub artifact_kind: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub meta: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkCheckpoint {
    pub id: String,
    pub unit_id: String,
    pub round: i32,
    pub ref_token: String,
    pub summary: String,
    pub artifact_count: i64,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkVerification {
    pub id: i64,
    pub unit_id: String,
    pub checkpoint_id: String,
    pub verifier_id: String,
    pub command_label: String,
    pub passed: bool,
    pub exit_code: i32,
    pub summary: String,
    pub log_tail: String,
    #[serde(default)]
    pub evidence_paths: Vec<String>,
    pub duration_ms: i64,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkReview {
    pub id: i64,
    pub stage_id: String,
    pub order_id: String,
    pub reviewer_agent_id: String,
    pub reviewer_name: String,
    /// `"approved"` | `"changes_requested"` | `"blocked_upstream"` | `"uncertain"`
    pub verdict: String,
    pub summary: String,
    #[serde(default)]
    pub target_unit_ids: Vec<String>,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkUnit {
    pub id: String,
    pub order_id: String,
    pub stage_id: String,
    pub title: String,
    pub brief_override: String,
    pub workspace_id: String,
    pub target_cwd: String,
    pub driver_id: String,
    pub agent_id: String,
    pub provider_session_id: String,
    pub sandbox_path: String,
    #[serde(default)]
    pub sandbox_meta: Map<String, Value>,
    pub status: WorkUnitStatus,
    pub current_round: i32,
    pub retry_count: i32,
    pub summary: String,
    pub error: String,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default)]
    pub checkpoints: Vec<WorkCheckpoint>,
    #[serde(default)]
    pub latest_artifacts: Vec<WorkArtifact>,
    #[serde(default)]
    pub latest_verification: Option<WorkVerification>,
    #[serde(default)]
    pub activity_steps: Vec<ExecutionStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkStage {
    pub id: String,
    pub order_id: String,
    pub stage_index: i32,
    pub title: String,
    pub role_key: String,
    pub stage_kind: WorkStageKind,
    pub status: WorkStageStatus,
    pub join_summary: String,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default)]
    pub units: Vec<WorkUnit>,
    #[serde(default)]
    pub reviews: Vec<WorkReview>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkOrder {
    pub id: String,
    #[serde(default)]
    pub space_id: String,
    pub title: String,
    pub brief: String,
    pub root_workspace_id: String,
    pub source_room_id: String,
    pub source_msg_id: Option<i64>,
    pub card_msg_id: Option<i64>,
    #[serde(default)]
    pub source_doc_ids: Vec<i64>,
    pub isolation_mode: IsolationMode,
    pub approval_policy: ApprovalPolicy,
    #[serde(default)]
    pub effect_level: EffectLevel,
    pub status: WorkOrderStatus,
    pub current_stage_index: i32,
    pub max_rework_rounds: i32,
    pub rework_count: i32,
    pub delivery_summary: String,
    #[serde(default)]
    pub parent_agent_id: String,
    #[serde(default)]
    pub next_role: String,
    #[serde(default)]
    pub parent_summary: String,
    #[serde(default)]
    pub target_order_id: String,
    /// Optional parent WorkOrder ID when spawned as a fractal subtask branch.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent_order_id: String,
    /// Optional predecessor WorkOrder IDs that must finish before this order auto-wakes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on_order_ids: Vec<String>,
    /// Execution routing mode (`chief_auto` | `squad` | `single_agent` | `borrow_offer` | `human_member` | `""`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub execution_mode: String,
    /// Verbatim original user utterance captured at creation (used for provenance & Phase 2 quote anchors).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw_input: String,
    /// Task-shell collaboration metadata (three-time schedule, human owner, collaborators, contract,
    /// dynamic spawns, question cards) persisted cleanly in SQLite.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub task_meta: Map<String, Value>,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default)]
    pub stages: Vec<WorkStage>,
}

impl WorkOrder {
    /// Returns `true` when at least one Produce unit uses a sandbox file-mutating driver
    /// (`git_worktree` / `file_asset`) rather than read-only `knowledge_doc` or `direct_action`.
    pub fn has_mutating_produce_stage(&self) -> bool {
        self.stages.iter().any(|st| {
            st.stage_kind == WorkStageKind::Produce
                && st.units.iter().any(|u| {
                    !u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                        && !u.driver_id.eq_ignore_ascii_case("direct_action")
                })
        })
    }

    /// Returns `true` when this order is purely read-only knowledge work (research/planning/review)
    /// with zero workspace file mutation risk.
    pub fn is_knowledge_only(&self) -> bool {
        !self.has_mutating_produce_stage() && !self.is_direct_action_only()
    }

    /// Returns `true` when all Produce units run via lightweight `direct_action` (W1 Additive or
    /// W2 Action) with no sandbox-mutating driver (`git_worktree` / `file_asset`).
    pub fn is_direct_action_only(&self) -> bool {
        !self.has_mutating_produce_stage()
            && self.stages.iter().any(|st| {
                st.stage_kind == WorkStageKind::Produce
                    && st
                        .units
                        .iter()
                        .any(|u| u.driver_id.eq_ignore_ascii_case("direct_action"))
            })
    }

    /// Returns `true` when this order was initiated by a Parent Agent in group chat as a
    /// scoped single-step work order (sub-agents report strictly to parent; parent returns to chat).
    pub fn is_scoped_parent_order(&self) -> bool {
        !self.parent_agent_id.trim().is_empty()
    }

    /// Return the latest persisted review verdict on the order's current stage (if it is a Review stage).
    pub fn latest_review_verdict(&self) -> Option<&str> {
        self.stages
            .get(self.current_stage_index.max(0) as usize)
            .filter(|st| st.stage_kind == WorkStageKind::Review)
            .and_then(|st| st.reviews.iter().max_by_key(|r| r.id))
            .map(|r| r.verdict.as_str())
    }

    /// True when the order was paused specifically because a Review stage determined the Produce
    /// unit is blocked by an upstream deliverable or external environment prerequisite.
    pub fn is_paused_by_upstream_blocker(&self) -> bool {
        self.status == WorkOrderStatus::Paused
            && self.latest_review_verdict() == Some("blocked_upstream")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactPreview {
    pub relative_path: String,
    pub artifact_kind: String,
    pub change_kind: String,
    #[serde(default)]
    pub diff_text: String,
    #[serde(default)]
    pub text_content: String,
    #[serde(default)]
    pub image_data_url: String,
    #[serde(default)]
    pub before_image_data_url: String,
    pub size_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverDetectionInfo {
    pub driver_id: String,
    pub is_git_repo: bool,
    pub current_branch: String,
    pub supported_delivery_modes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateWorkUnitInput {
    pub title: String,
    #[serde(default)]
    pub brief_override: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub target_cwd: String,
    #[serde(default)]
    pub driver_id: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub target_subdir: String,
    #[serde(default)]
    pub spawn_spec: Option<DynamicSpawnSpec>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateWorkStageInput {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub role_key: String,
    #[serde(default)]
    pub stage_kind: WorkStageKind,
    pub units: Vec<CreateWorkUnitInput>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateWorkOrderInput {
    pub title: String,
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub root_workspace_id: String,
    #[serde(default)]
    pub source_room_id: String,
    #[serde(default)]
    pub source_msg_id: Option<i64>,
    #[serde(default)]
    pub source_doc_ids: Vec<i64>,
    #[serde(default)]
    pub isolation_mode: IsolationMode,
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    #[serde(default)]
    pub effect_level: Option<EffectLevel>,
    #[serde(default)]
    pub max_rework_rounds: Option<i32>,
    #[serde(default)]
    pub parent_agent_id: String,
    #[serde(default)]
    pub next_role: String,
    #[serde(default)]
    pub target_order_id: String,
    #[serde(default)]
    pub parent_order_id: String,
    #[serde(default)]
    pub depends_on_order_ids: Vec<String>,
    #[serde(default)]
    pub execution_mode: String,
    #[serde(default)]
    pub raw_input: String,
    #[serde(default)]
    pub task_meta: Map<String, Value>,
    #[serde(default)]
    pub stages: Vec<CreateWorkStageInput>,
}

/// Partial update payload for Task-Shell metadata persisted directly on `work_orders`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateWorkOrderMetaInput {
    pub parent_order_id: Option<String>,
    pub depends_on_order_ids: Option<Vec<String>>,
    pub execution_mode: Option<String>,
    pub raw_input: Option<String>,
    /// Keys in this map are shallow-merged into `work_orders.task_meta_json` (null removes a key).
    pub task_meta_patch: Option<Map<String, Value>>,
}

/// Server-verified capability request issued by One's MCP / Work control plane when an agent
/// requests local filesystem write permission in a read-only group chat.
/// The frontend renders the approval button strictly from this backend-signed payload (zero role guessing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritePermissionRequest {
    pub title: String,
    pub brief: String,
    pub applicant_agent_id: String,
    pub applicant_name: String,
    pub role: String,
    pub next_role: String,
    pub target_cwd: String,
    pub driver_id: String,
    #[serde(default)]
    pub effect_level: EffectLevel,
    #[serde(default)]
    pub doc_ids: Vec<i64>,
    #[serde(default)]
    pub subtasks: Vec<WorkSubtaskSpec>,
    #[serde(default)]
    pub target_subdir: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct QuickLaunchWorkOrderInput {
    pub room_id: String,
    #[serde(default)]
    pub source_msg_id: Option<i64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub suggested_roles: Vec<String>,
    #[serde(default)]
    pub policy_override: Option<ApprovalPolicy>,
    #[serde(default)]
    pub effect_level: Option<EffectLevel>,
    /// When present, launches a scoped execution owned directly by the verified applicant agent
    /// (from a backend-signed `WritePermissionRequest`), independent of the agent's role label.
    #[serde(default)]
    pub applicant_agent_id: String,
    #[serde(default)]
    pub next_role: String,
    #[serde(default)]
    pub doc_ids: Vec<i64>,
    #[serde(default)]
    pub subtasks: Vec<WorkSubtaskSpec>,
    #[serde(default)]
    pub target_subdir: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeliverWorkOrderInput {
    /// Git: `"squash"` (default) | `"merge"` | `"keep_branch"`; FileAsset: `"apply_merge_back"`
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub commit_message: String,
    #[serde(default)]
    pub apply_deletes: bool,
    #[serde(default = "default_true")]
    pub cleanup_sandboxes: bool,
    /// Optional target subfolder inside `target_cwd` when delivering a blank FileAsset sandbox.
    #[serde(default)]
    pub target_subdir: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReworkWorkOrderInput {
    pub feedback: String,
    #[serde(default)]
    pub target_unit_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkDeliveryResult {
    pub order: WorkOrder,
    pub unit_summaries: Vec<String>,
}

/// Request payload for invoking a real read-only backend Agent from the L1 task sidebar `@mention`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AskWorkOrderAgentInput {
    pub order_id: String,
    #[serde(default)]
    pub question_id: String,
    /// Explicit permanent or task-scoped ephemeral Agent ID; empty resolves strong Chief/Planner.
    #[serde(default)]
    pub target_agent_id: String,
    pub prompt: String,
    #[serde(default)]
    pub evidence_ref: String,
}

/// Result returned after persisting a read-only Agent reply onto a task's QuestionCard discussions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskWorkOrderAgentResult {
    pub order: WorkOrder,
    pub reply_agent_id: String,
    pub reply_agent_name: String,
    pub reply_content: String,
}

/// Infer universal `artifact_kind` purely from file path basename/extension.
pub fn classify_artifact_kind(relative_path: &str) -> &'static str {
    let basename = relative_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(relative_path)
        .to_ascii_lowercase();
    if matches!(
        basename.as_str(),
        "dockerfile" | "makefile" | "cmakelists.txt" | ".gitignore" | ".env" | ".editorconfig"
    ) || basename.starts_with("dockerfile.")
        || basename.starts_with(".env.")
    {
        return "code";
    }
    let ext = match basename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => "",
    };
    match ext {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" => "image",
        "md" | "mdx" | "markdown" => "markdown",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt"
        | "cs" | "c" | "cc" | "cpp" | "h" | "hpp" | "swift" | "rb" | "php" | "sh" | "zsh"
        | "bash" | "sql" | "json" | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "scss"
        | "less" | "vue" | "svelte" | "txt" | "ini" | "env" | "hlsl" | "glsl" | "shader" => "code",
        "blend" | "fbx" | "glb" | "gltf" | "obj" | "stl" | "usd" | "usdz" | "psd" | "ai"
        | "pdf" | "docx" | "xlsx" | "pptx" | "zip" | "tar" | "gz" | "mp4" | "mov" | "wav"
        | "mp3" | "ogg" | "ttf" | "otf" | "woff2" | "wasm" | "exe" | "dmg" => "binary",
        _ => "other",
    }
}
