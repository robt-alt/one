//! External Inbound Event Models (`P5` / `Slice 2D-1` & `2D-2` foundation).
//!
//! Defines the unified inbound event envelope (Webhook / Feishu / DingTalk / Generic Ticket),
//! per-space source configs (with secret redaction on read views), deterministic pre-filter specs,
//! trigger rules, idempotent delivery receipts, and D33/A75 post-confirmation writeback drafts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Supported external inbound event platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventPlatform {
    Webhook,
    Feishu,
    Dingtalk,
    Ticket,
}

impl EventPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Feishu => "feishu",
            Self::Dingtalk => "dingtalk",
            Self::Ticket => "ticket",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "webhook" | "generic" => Ok(Self::Webhook),
            "feishu" | "lark" => Ok(Self::Feishu),
            "dingtalk" | "ding" => Ok(Self::Dingtalk),
            "ticket" | "jira" | "issue" => Ok(Self::Ticket),
            other => Err(format!(
                "Unsupported event platform `{other}`; expected webhook|feishu|dingtalk|ticket"
            )),
        }
    }
}

/// Stored configuration for a single external event connection (`one_event_sources`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSourceConfig {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub platform: EventPlatform,
    pub enabled: bool,
    /// Raw HMAC / verification secret stored only in SQLite (NEVER returned verbatim in public views!).
    #[serde(default)]
    pub signing_secret: String,
    /// Optional explicit signature header override (defaults to platform standard header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_header: Option<String>,
    /// Optional allowlisted source channels/groups (empty = allow any channel).
    #[serde(default)]
    pub allowed_channels: Vec<String>,
    /// Optional allowlisted senders (empty = allow any sender).
    #[serde(default)]
    pub allowed_senders: Vec<String>,
    /// Optional allowlisted event types (empty = allow any event type).
    #[serde(default)]
    pub allowed_event_types: Vec<String>,
    /// Token-bucket burst capacity per `(space_id, source_id)` (`A68`).
    #[serde(default = "default_rate_capacity")]
    pub rate_limit_capacity: u32,
    /// Token-bucket refill rate (tokens per minute) per `(space_id, source_id)`.
    #[serde(default = "default_rate_refill_per_min")]
    pub rate_limit_refill_per_min: f64,
    /// Max simultaneous active runs allowed for this source (`A68`).
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent_runs: u32,
    /// Optional associated One plugin ID (for writeback authorization & ownership).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub updated_at: f64,
}

fn default_rate_capacity() -> u32 {
    12
}

fn default_rate_refill_per_min() -> f64 {
    12.0
}

fn default_max_concurrent() -> u32 {
    3
}

/// Redacted view returned to frontend/IPC callers (masks `signing_secret`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSourceView {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub platform: EventPlatform,
    pub enabled: bool,
    pub has_signing_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_header: Option<String>,
    pub allowed_channels: Vec<String>,
    pub allowed_senders: Vec<String>,
    pub allowed_event_types: Vec<String>,
    pub rate_limit_capacity: u32,
    pub rate_limit_refill_per_min: f64,
    pub max_concurrent_runs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub inbound_path: String,
    pub created_at: f64,
    pub updated_at: f64,
}

impl From<&EventSourceConfig> for EventSourceView {
    fn from(src: &EventSourceConfig) -> Self {
        Self {
            id: src.id.clone(),
            space_id: src.space_id.clone(),
            name: src.name.clone(),
            platform: src.platform,
            enabled: src.enabled,
            has_signing_secret: !src.signing_secret.trim().is_empty(),
            signature_header: src.signature_header.clone(),
            allowed_channels: src.allowed_channels.clone(),
            allowed_senders: src.allowed_senders.clone(),
            allowed_event_types: src.allowed_event_types.clone(),
            rate_limit_capacity: src.rate_limit_capacity,
            rate_limit_refill_per_min: src.rate_limit_refill_per_min,
            max_concurrent_runs: src.max_concurrent_runs,
            plugin_id: src.plugin_id.clone(),
            inbound_path: format!("/api/events/inbound/{}", src.id),
            created_at: src.created_at,
            updated_at: src.updated_at,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveEventSourceInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    pub name: String,
    pub platform: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Optional secret update: `None` preserves existing secret on edit; required on create.
    #[serde(default)]
    pub signing_secret: Option<String>,
    #[serde(default)]
    pub signature_header: Option<String>,
    #[serde(default)]
    pub allowed_channels: Vec<String>,
    #[serde(default)]
    pub allowed_senders: Vec<String>,
    #[serde(default)]
    pub allowed_event_types: Vec<String>,
    #[serde(default)]
    pub rate_limit_capacity: Option<u32>,
    #[serde(default)]
    pub rate_limit_refill_per_min: Option<f64>,
    #[serde(default)]
    pub max_concurrent_runs: Option<u32>,
    #[serde(default)]
    pub plugin_id: Option<String>,
}

/// Deterministic pre-filter & structured field matching specification (`A45`, `A67`–`A69`, `D90`).
/// Evaluated locally with **ZERO** LLM calls; keywords/prefix only apply when explicitly set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFilterSpec {
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub senders: Vec<String>,
    #[serde(default)]
    pub event_types: Vec<String>,
    /// Exact key/value match against trusted structured `envelope.fields` (case-insensitive value match).
    #[serde(default)]
    pub required_fields: BTreeMap<String, String>,
    /// If non-empty, text (or structured summary) must match AT LEAST ONE keyword (case-insensitive).
    #[serde(default)]
    pub keywords_any: Vec<String>,
    /// If non-empty, text must contain ALL listed keywords (case-insensitive).
    #[serde(default)]
    pub keywords_all: Vec<String>,
    /// If any excluded keyword appears in text, event is immediately skipped.
    #[serde(default)]
    pub exclude_keywords: Vec<String>,
    /// Optional required prefix on trimmed message text (only evaluated when `Some` and non-empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

/// Condition mode on an `EventTriggerRule`:
/// - `FixedOnly`: deterministic `EventFilterSpec` decides directly (0 LLM calls, 0 triage identity).
/// - `AiSemantic`: after deterministic pre-filter passes, invokes D37 strictly toolless triage (Slice 2D-2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventTriggerCondition {
    FixedOnly,
    AiSemantic {
        instruction: String,
        /// Optional explicit target user identity (e.g. `"LT"`) checked by D37 grounding guardrails.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_user: Option<String>,
        /// When true, `matched` requires a concrete grounded subject/ticket reference (`A67`).
        #[serde(default)]
        require_subject_ref: bool,
        /// Persisted D37 [`EventTriageIdentity`] JSON generated on save (0 permanent agents; `A94`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        triage_identity_json: Option<String>,
    },
}

impl Default for EventTriggerCondition {
    fn default() -> Self {
        Self::FixedOnly
    }
}

/// Persisted event trigger rule bound to a `(space_id, source_id)` (`one_event_rules`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTriggerRule {
    pub id: String,
    pub space_id: String,
    pub source_id: String,
    pub version: i64,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub filter: EventFilterSpec,
    #[serde(default)]
    pub condition: EventTriggerCondition,
    /// D19 target kind: `"workflow"` | `"agent_instruction"` | `"create_task"`.
    pub action_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_assignee_id: Option<String>,
    /// D38 / A98 / A99: Optional local project/workspace ID verified strictly on THIS local host!
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_project_id: Option<String>,
    /// D33 / A75 / A98: Authorized plugin & capability for post-confirmation external writeback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writeback_plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writeback_capability_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writeback_target_channel: Option<String>,
    /// Defaults to `true`: external writeback always requires human confirmation first (`D33`, `A75`).
    #[serde(default = "default_true")]
    pub require_human_confirm_writeback: bool,
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent_runs: u32,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub updated_at: f64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveEventRuleInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    pub source_id: String,
    pub name: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub filter: EventFilterSpec,
    #[serde(default)]
    pub condition: EventTriggerCondition,
    pub action_kind: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub instruction_text: Option<String>,
    #[serde(default)]
    pub task_title: Option<String>,
    #[serde(default)]
    pub task_project_id: Option<String>,
    #[serde(default)]
    pub task_assignee_id: Option<String>,
    #[serde(default)]
    pub local_project_id: Option<String>,
    #[serde(default)]
    pub writeback_plugin_id: Option<String>,
    #[serde(default)]
    pub writeback_capability_id: Option<String>,
    #[serde(default)]
    pub writeback_target_channel: Option<String>,
    #[serde(default)]
    pub require_human_confirm_writeback: Option<bool>,
    #[serde(default)]
    pub max_concurrent_runs: Option<u32>,
}

/// Normalized inbound event envelope produced from Webhook / Feishu / DingTalk / Ticket payloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundEventEnvelope {
    pub source_id: String,
    pub platform: EventPlatform,
    pub external_event_id: String,
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted_text: Option<String>,
    /// Trusted structured fields supplied by the platform/webhook (used for 0-LLM field rules).
    #[serde(default)]
    pub fields: BTreeMap<String, Value>,
    pub occurred_at: f64,
    /// Reserved causation metadata populated/verified by One host (never trusted blindly from body; `Slice 2D-2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_root_id: Option<String>,
    #[serde(default)]
    pub causation_chain: Vec<String>,
    #[serde(default)]
    pub hop_depth: u32,
}

/// D33 standardized event source context passed downstream to workflows, tasks, and writebacks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSourceContext {
    pub space_id: String,
    pub platform: EventPlatform,
    pub source_id: String,
    pub external_event_id: String,
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    pub text: String,
    #[serde(default)]
    pub fields: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_project_cwd: Option<String>,
}

/// Persisted delivery & evaluation receipt (`one_event_receipts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventReceiptRecord {
    pub receipt_id: String,
    pub space_id: String,
    pub source_id: String,
    pub external_event_id: String,
    pub rule_id: String,
    pub rule_version: i64,
    /// `"dispatched"` | `"skipped_filter"` | `"skipped_rate_limited"` | `"skipped_disabled"`
    /// | `"skipped_space_deleted"` | `"skipped_local_dir_missing"` | `"skipped_concurrency_cap"`
    /// | `"pending_semantic_triage"` | `"failed"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_detail: Option<String>,
    pub evaluation_path: String,
    pub llm_calls: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_turn_id: Option<String>,
    pub source_context_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_root_id: Option<String>,
    #[serde(default = "default_empty_array_json")]
    pub causation_chain_json: String,
    #[serde(default)]
    pub hop_depth: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage_provider_id: Option<String>,
    pub received_at: f64,
    pub updated_at: f64,
}

fn default_empty_array_json() -> String {
    "[]".to_string()
}

/// Result returned by inbound event ingestion (HTTP or direct service invocation).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestEventResult {
    pub accepted: bool,
    pub deduplicated: bool,
    pub rate_limited: bool,
    /// Present when responding to a verified Feishu URL verification challenge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge: Option<String>,
    pub space_id: String,
    pub source_id: String,
    pub external_event_id: String,
    pub dispatched_count: usize,
    pub llm_calls_made: u32,
    pub receipts: Vec<EventReceiptRecord>,
}

/// D33 / A75 / A98 post-confirmation external writeback draft & sent record (`one_event_writebacks`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventWritebackRecord {
    pub writeback_id: String,
    pub space_id: String,
    pub receipt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub source_id: String,
    pub platform: EventPlatform,
    pub plugin_id: String,
    pub capability_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    pub draft_revision: i64,
    pub draft_body: String,
    /// Content/target fingerprint binding `(ticket_id, target_channel_id, reply_to_message_id, draft_body)`
    /// so stale confirm requests cannot send outdated content (`A75`)!
    pub draft_target_key: String,
    /// `"pending_confirm"` | `"confirmed_sent"` | `"failed"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_root_id: Option<String>,
    #[serde(default = "default_empty_array_json")]
    pub causation_chain_json: String,
    #[serde(default)]
    pub hop_depth: u32,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareEventWritebackInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub receipt_id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub capability_id: Option<String>,
    #[serde(default)]
    pub target_channel_id: Option<String>,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub ticket_id: Option<String>,
    /// D33 / A82: When true ("回复触发消息" mode), requires a verified `reply_to_message_id`;
    /// if missing, fails cleanly (`event.writeback_missing_reply_ref`) with 0 sends!
    #[serde(default)]
    pub require_reply_reference: bool,
    pub draft_body: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviseEventWritebackInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub writeback_id: String,
    pub expected_draft_revision: i64,
    #[serde(default)]
    pub ticket_id: Option<String>,
    #[serde(default)]
    pub target_channel_id: Option<String>,
    pub draft_body: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmEventWritebackInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub writeback_id: String,
    pub expected_draft_revision: i64,
    #[serde(default)]
    pub expected_target_key: Option<String>,
}
