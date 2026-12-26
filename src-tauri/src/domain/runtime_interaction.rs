use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

/// Provider-agnostic runtime permission tier mapped from One's `ApprovalPolicy` (Workbench)
/// and `Agent.sandbox_mode` (1-on-1 DM / group chat).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimePermissionMode {
    /// Strictly read-only: no file writes or shell mutations; only user-facing `UserInput` prompts pass through.
    ReadOnly,
    /// Supervised step-by-step approval: untrusted commands, edits, escalations, and 3rd-party MCP prompt the user.
    Supervised,
    /// In-sandbox routine writes/commands run automatically; out-of-sandbox paths, network, escalations, or 3rd-party MCP prompt the user.
    SandboxAskEscalation,
    /// Full autonomous access: no approval prompts (only explicit `UserInput` questions pass through).
    FullAuto,
}

impl RuntimePermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Supervised => "supervised",
            Self::SandboxAskEscalation => "safe",
            Self::FullAuto => "auto",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read_only" | "read-only" => Self::ReadOnly,
            "supervised" => Self::Supervised,
            "auto" | "full_auto" | "full-auto" => Self::FullAuto,
            _ => Self::SandboxAskEscalation,
        }
    }
}

/// Unified interaction kind surfaced from any bidirectional CLI / protocol harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionKind {
    Approval,
    UserInput,
}

/// High-level action category for `Approval` cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalCategory {
    Command,
    FileChange,
    Permissions,
    Mcp,
    Other,
}

/// Selectable choice inside a structured `UserInput` prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

fn default_true() -> bool {
    true
}

/// Single structured question raised by a CLI harness (e.g. `requestUserInput`, `AskUserQuestion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionQuestion {
    pub id: String,
    #[serde(default)]
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<RuntimeInteractionOption>,
    #[serde(default)]
    pub allow_other: bool,
    #[serde(default)]
    pub is_secret: bool,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub multi_select: bool,
}

/// Caller context injected into `LocalProviderContext` by `turn_runner` / `unit_runner`
/// so provider adapters stay decoupled from One's room/order/agent orchestration state.
#[derive(Debug, Clone, Default)]
pub struct RuntimeInteractionContext {
    pub provider_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub room_id: String,
    pub order_id: String,
    pub unit_id: String,
}

/// Provider-agnostic pending interactive request emitted to the UI and held open
/// while the underlying CLI harness waits for the user's decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInteractionRequest {
    pub request_id: String,
    pub provider_id: String,
    pub agent_id: String,
    pub agent_name: String,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub order_id: String,
    #[serde(default)]
    pub unit_id: String,
    pub kind: RuntimeInteractionKind,
    pub category: ApprovalCategory,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub file_paths: Vec<String>,
    #[serde(default)]
    pub diff_preview: String,
    #[serde(default)]
    pub allow_session_option: bool,
    #[serde(default)]
    pub questions: Vec<RuntimeInteractionQuestion>,
    pub created_at_ms: i64,
}

/// User decision returned for a pending `RuntimeInteractionRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

impl ApprovalDecision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowSession => "allow_session",
            Self::Deny => "deny",
        }
    }
}

/// Unified response payload sent back from the UI to resume the suspended CLI harness turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInteractionResponse {
    pub decision: ApprovalDecision,
    #[serde(default)]
    pub answers: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub note: String,
}

impl RuntimeInteractionResponse {
    pub fn deny(note: impl Into<String>) -> Self {
        Self {
            decision: ApprovalDecision::Deny,
            answers: HashMap::new(),
            note: note.into(),
        }
    }
}

pub type RuntimeInteractionFuture<'a> =
    Pin<Box<dyn Future<Output = RuntimeInteractionResponse> + Send + 'a>>;

/// Provider-agnostic async bridge injected into `LocalProviderContext`.
/// Any bidirectional CLI/ACP adapter translates its native approval/question frame into
/// [`RuntimeInteractionRequest`], awaits [`Self::request`], and writes back the native reply.
pub trait RuntimeInteractionHandler: Send + Sync {
    fn request<'a>(&'a self, req: RuntimeInteractionRequest) -> RuntimeInteractionFuture<'a>;
}

/// Returns true when `ctx` belongs to an active Workbench WorkOrder (already authorized to run
/// in its isolated sandbox or approved W2 direct-action scope).
pub fn is_approved_work_order_ctx(ctx: Option<&RuntimeInteractionContext>) -> bool {
    ctx.is_some_and(|c| !c.order_id.trim().is_empty())
}

/// Returns true when One's host `RuntimeInteractionHub` can scope an in-memory `AllowSession`
/// grant for `ctx` (either a `WorkUnit` or a `RoomAgent` scope), even if the underlying ACP CLI
/// (such as `agy`) only exposes `allow_once` on the wire.
pub fn has_host_session_grant_scope(ctx: Option<&RuntimeInteractionContext>) -> bool {
    ctx.is_some_and(|c| !c.order_id.trim().is_empty() || !c.room_id.trim().is_empty())
}

#[cfg(test)]
#[path = "runtime_interaction_tests.rs"]
mod tests;
