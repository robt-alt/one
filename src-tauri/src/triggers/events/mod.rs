//! External Event Inbound Gateway (`Wave 2D — Slice 2D-1` & `2D-2`).
//!
//! SRP submodule layout:
//! - `model`: unified inbound envelope, redacted source views, rules, receipts, writebacks
//! - `signature`: RFC 2104 HMAC-SHA256 / Feishu / DingTalk / Ticket signature verification & parsers
//! - `rate_limit`: per-`(space_id, source_id)` token-bucket storm guard
//! - `filter`: 0-LLM deterministic pre-filters & structured field rules
//! - `triage`: D37 strictly toolless semantic triage, fact-first JSON schema, code grounding guardrails
//! - `causation`: T-P3-03 host-verified `causation_chain` & `hop_depth` loop prevention
//! - `store`: SQLite schema (`p5_external_events_v1` + `v2`) & atomic dedup persistence
//! - `service`: `EventGatewayService` orchestration & post-confirmation writeback

pub mod causation;
pub mod filter;
pub mod model;
pub mod rate_limit;
pub mod service;
pub mod signature;
pub mod store;
pub mod triage;

pub use causation::{
    evaluate_causation_guard, resolve_host_causation_in_tx, CausationHop, HostCausationLineage,
    LoopCheckVerdict, MAX_CAUSATION_HOPS,
};
pub use filter::{evaluate_event_filter, evaluate_source_scope, FilterOutcome};
pub use model::{
    ConfirmEventWritebackInput, EventFilterSpec, EventPlatform, EventReceiptRecord,
    EventSourceConfig, EventSourceContext, EventSourceView, EventTriggerCondition,
    EventTriggerRule, EventWritebackRecord, InboundEventEnvelope, IngestEventResult,
    PrepareEventWritebackInput, ReviseEventWritebackInput, SaveEventRuleInput,
    SaveEventSourceInput,
};
pub use rate_limit::TokenBucketLimiter;
pub use service::{compute_writeback_target_key, EventGatewayService};
pub use signature::{
    hmac_sha256, parse_platform_payload, sign_dingtalk, sign_feishu_v2, sign_webhook_body,
    verify_platform_signature, ParsedInboundPayload,
};
pub use store::apply_p5_external_events_schema;
pub use triage::{
    build_event_triage_json_schema, build_event_triage_prompts, build_triage_identity,
    parse_and_ground_triage_output, BuiltinLocalEventTriageEvaluator, EventSemanticEvaluator,
    EventTriageDecision, EventTriageIdentity, EventTriageOutcome, RawTriageResponse, ToollessProof,
    UnprovenProviderEvaluator,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod triage_causation_tests;
