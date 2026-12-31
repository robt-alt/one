//! External Event Inbound Gateway Service (`Wave 2D — Slice 2D-1` & `2D-2`).
//!
//! Responsibilities:
//! 1. Manage per-space inbound event sources (`webhook` / `feishu` / `dingtalk` / `ticket`)
//!    and event trigger rules (`one_event_sources`, `one_event_rules`), auto-generating
//!    declarative D37 [`EventTriageIdentity`] ONLY for `AiSemantic` rules (0 permanent agents; `A94`).
//! 2. Authenticate inbound HTTP requests via cryptographic signatures/secrets BEFORE parsing
//!    untrusted payloads.
//! 3. Enforce `(space_id, source_id, external_event_id)` atomic deduplication, deleted-space
//!    protection (`A276`), token-bucket rate limiting (`A68`), host-reconstructed `causation_chain`
//!    & `hop_depth` loop guards (`T-P3-03`), deterministic 0-LLM pre-filters (`A45`, `A67`–`A69`),
//!    D37 strictly toolless AI semantic triage with code grounding guardrails & mid-triage CAS
//!    invalidation (`A94`–`A96`), local host project directory verification (`A98`–`A99`),
//!    and concurrency caps.
//! 4. Dispatch matched rules to local Workflow / Agent / Task targets with full D33
//!    `EventSourceContext`, and provide post-confirmation external writeback (`A75`, `A98`)
//!    carrying the verified causation lineage across restarts.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::infra::sqlite::Database;
use crate::plugins::{GatewayInvocationResponse, PluginService};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::triggers::events::causation::{
    evaluate_causation_guard, resolve_host_causation_in_tx, HostCausationLineage, LoopCheckVerdict,
};
use crate::triggers::events::filter::{evaluate_event_filter, evaluate_source_scope, FilterOutcome};
use crate::triggers::events::model::{
    ConfirmEventWritebackInput, EventPlatform, EventReceiptRecord, EventSourceConfig,
    EventSourceContext, EventSourceView, EventTriggerCondition, EventTriggerRule,
    EventWritebackRecord, InboundEventEnvelope, IngestEventResult, PrepareEventWritebackInput,
    ReviseEventWritebackInput, SaveEventRuleInput, SaveEventSourceInput,
};
use crate::triggers::events::rate_limit::TokenBucketLimiter;
use crate::triggers::events::signature::{
    parse_platform_payload, sha256_hex, verify_platform_signature, ParsedInboundPayload,
};
use crate::triggers::events::store;
use crate::triggers::events::triage::{
    build_event_triage_json_schema, build_event_triage_prompts, build_triage_identity,
    parse_and_ground_triage_output, EventSemanticEvaluator, EventTriageDecision,
    EventTriageIdentity,
};
use crate::triggers::model::{
    ScheduleDispatchPort, ScheduledAgentInstructionRequest, ScheduledCreateTaskRequest,
};
use crate::workflows::{StartWorkflowRunInput, WorkflowService};

const INGRESS_RULE_ID: &str = "__ingress__";

struct RuleEvalOutcome {
    receipt: EventReceiptRecord,
    dispatched: bool,
    llm_calls: u32,
    deduplicated: bool,
}

#[derive(Clone)]
pub struct EventGatewayService {
    db: Database,
    workflows: Arc<WorkflowService>,
    plugins: Arc<PluginService>,
    dispatcher: Option<Arc<dyn ScheduleDispatchPort>>,
    semantic_evaluator: Option<Arc<dyn EventSemanticEvaluator>>,
    rate_limiter: TokenBucketLimiter,
}

impl EventGatewayService {
    pub fn new(db: Database, workflows: WorkflowService, plugins: PluginService) -> Self {
        Self {
            db,
            workflows: Arc::new(workflows),
            plugins: Arc::new(plugins),
            dispatcher: None,
            semantic_evaluator: None,
            rate_limiter: TokenBucketLimiter::new(),
        }
    }

    pub fn with_dispatcher(mut self, dispatcher: Arc<dyn ScheduleDispatchPort>) -> Self {
        self.dispatcher = Some(dispatcher);
        self
    }

    /// Attach a D37 semantic triage evaluator (verified for `supports_strict_toolless` at runtime!).
    pub fn with_semantic_evaluator(mut self, evaluator: Arc<dyn EventSemanticEvaluator>) -> Self {
        self.semantic_evaluator = Some(evaluator);
        self
    }

    pub fn resolve_space_id(&self, explicit: Option<&str>) -> AppResult<String> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(raw.to_string());
        }
        self.db
            .read_snapshot(|conn| Ok(Database::active_space_id_in_tx(conn)))
    }

    // ========================================================================
    // Event Source CRUD (Secrets Masked on Read Views)
    // ========================================================================

    pub fn list_event_sources(&self, space_id: Option<&str>) -> AppResult<Vec<EventSourceView>> {
        let space = self.resolve_space_id(space_id)?;
        let rows = self
            .db
            .read_snapshot(|conn| store::list_event_sources_in_tx(conn, &space))?;
        Ok(rows.iter().map(EventSourceView::from).collect())
    }

    pub fn save_event_source(&self, input: SaveEventSourceInput) -> AppResult<EventSourceView> {
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::validation("event.source_name_empty"));
        }
        let platform = EventPlatform::parse(&input.platform).map_err(AppError::validation)?;
        let now = now_epoch();

        let existing = if let Some(ref raw_id) = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.db
                .read_snapshot(|conn| store::get_event_source_by_id_in_tx(conn, raw_id))?
                .filter(|s| s.space_id == space)
        } else {
            None
        };

        let secret = match input
            .signing_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => s.to_string(),
            None => existing
                .as_ref()
                .map(|e| e.signing_secret.clone())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("event.signing_secret_required"))?,
        };

        let src = EventSourceConfig {
            id: existing
                .as_ref()
                .map(|e| e.id.clone())
                .or_else(|| {
                    input
                        .id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| uid("evsrc")),
            space_id: space,
            name: name.to_string(),
            platform,
            enabled: input
                .enabled
                .unwrap_or_else(|| existing.as_ref().map(|e| e.enabled).unwrap_or(true)),
            signing_secret: secret,
            signature_header: input
                .signature_header
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            allowed_channels: clean_str_list(input.allowed_channels),
            allowed_senders: clean_str_list(input.allowed_senders),
            allowed_event_types: clean_str_list(input.allowed_event_types),
            rate_limit_capacity: input
                .rate_limit_capacity
                .or_else(|| existing.as_ref().map(|e| e.rate_limit_capacity))
                .unwrap_or(12)
                .max(1),
            rate_limit_refill_per_min: input
                .rate_limit_refill_per_min
                .or_else(|| existing.as_ref().map(|e| e.rate_limit_refill_per_min))
                .unwrap_or(12.0)
                .max(0.0),
            max_concurrent_runs: input
                .max_concurrent_runs
                .or_else(|| existing.as_ref().map(|e| e.max_concurrent_runs))
                .unwrap_or(3)
                .max(1),
            plugin_id: input
                .plugin_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            created_at: existing.as_ref().map(|e| e.created_at).unwrap_or(now),
            updated_at: now,
        };

        self.db
            .write_tx(|tx| store::upsert_event_source_in_tx(tx, &src))?;
        Ok(EventSourceView::from(&src))
    }

    pub fn delete_event_source(
        &self,
        space_id: Option<&str>,
        source_id: &str,
    ) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .write_tx(|tx| store::delete_event_source_in_tx(tx, &space, source_id.trim()))
    }

    // ========================================================================
    // Event Trigger Rule CRUD (Auto-Generates D37 Triage Identity for AiSemantic Only)
    // ========================================================================

    pub fn list_event_rules(
        &self,
        space_id: Option<&str>,
        source_id: Option<&str>,
    ) -> AppResult<Vec<EventTriggerRule>> {
        let space = self.resolve_space_id(space_id)?;
        let sid = source_id.map(str::trim).filter(|s| !s.is_empty());
        self.db
            .read_snapshot(|conn| store::list_event_rules_in_tx(conn, &space, sid, false))
    }

    pub fn save_event_rule(&self, input: SaveEventRuleInput) -> AppResult<EventTriggerRule> {
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let source_id = input.source_id.trim();
        if source_id.is_empty() {
            return Err(AppError::validation("event.source_id_required"));
        }
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::validation("event.rule_name_empty"));
        }

        let src = self
            .db
            .read_snapshot(|conn| store::get_event_source_by_id_in_tx(conn, source_id))?
            .ok_or_else(|| {
                AppError::with_detail(
                    "event.source_not_found",
                    format!("Event source `{source_id}` not found"),
                )
            })?;
        if src.space_id != space {
            return Err(AppError::with_detail(
                "event.cross_space_source_forbidden",
                "Event source does not belong to target space",
            ));
        }

        let action_kind = match input.action_kind.trim() {
            "workflow" => "workflow".to_string(),
            "agent_instruction" | "chief_instruction" => "agent_instruction".to_string(),
            "create_task" => "create_task".to_string(),
            other => {
                return Err(AppError::validation(format!(
                    "event.invalid_action_kind:Unsupported target `{other}`"
                )))
            }
        };
        if action_kind == "workflow"
            && input
                .workflow_id
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(AppError::validation("event.workflow_id_required"));
        }

        let now = now_epoch();
        let existing = if let Some(ref raw_id) = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.db
                .read_snapshot(|conn| store::get_event_rule_in_tx(conn, &space, raw_id))?
        } else {
            None
        };
        let next_version = existing.as_ref().map(|e| e.version + 1).unwrap_or(1);

        // A94: Generate declarative D37 `EventTriageIdentity` ONLY for `AiSemantic` rules
        // (creating 0 permanent `agents`, 0 `work_orders`, and 0 `WorkflowRun`s!).
        // `FixedOnly` rules generate ZERO triage identities.
        let condition = match input.condition {
            EventTriggerCondition::FixedOnly => EventTriggerCondition::FixedOnly,
            EventTriggerCondition::AiSemantic {
                instruction,
                target_user,
                require_subject_ref,
                ..
            } => {
                let trimmed_inst = instruction.trim();
                if trimmed_inst.is_empty() {
                    return Err(AppError::validation("event.semantic_instruction_empty"));
                }
                let identity = build_triage_identity(
                    name,
                    trimmed_inst,
                    target_user.as_deref(),
                    require_subject_ref,
                    next_version,
                );
                let identity_json = serde_json::to_string(&identity).map_err(|e| {
                    AppError::internal(format!("Failed to serialize triage identity: {e}"))
                })?;
                EventTriggerCondition::AiSemantic {
                    instruction: trimmed_inst.to_string(),
                    target_user: clean_opt(target_user),
                    require_subject_ref,
                    triage_identity_json: Some(identity_json),
                }
            }
        };

        let rule = EventTriggerRule {
            id: existing
                .as_ref()
                .map(|e| e.id.clone())
                .or_else(|| {
                    input
                        .id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| uid("evrule")),
            space_id: space,
            source_id: source_id.to_string(),
            version: next_version,
            name: name.to_string(),
            enabled: input
                .enabled
                .unwrap_or_else(|| existing.as_ref().map(|e| e.enabled).unwrap_or(true)),
            filter: input.filter,
            condition,
            action_kind,
            workflow_id: clean_opt(input.workflow_id),
            agent_id: clean_opt(input.agent_id),
            instruction_text: clean_opt(input.instruction_text),
            task_title: clean_opt(input.task_title),
            task_project_id: clean_opt(input.task_project_id),
            task_assignee_id: clean_opt(input.task_assignee_id),
            local_project_id: clean_opt(input.local_project_id),
            writeback_plugin_id: clean_opt(input.writeback_plugin_id).or(src.plugin_id),
            writeback_capability_id: clean_opt(input.writeback_capability_id),
            writeback_target_channel: clean_opt(input.writeback_target_channel),
            require_human_confirm_writeback: input.require_human_confirm_writeback.unwrap_or(true),
            max_concurrent_runs: input
                .max_concurrent_runs
                .or_else(|| existing.as_ref().map(|e| e.max_concurrent_runs))
                .unwrap_or(src.max_concurrent_runs)
                .max(1),
            created_at: existing.as_ref().map(|e| e.created_at).unwrap_or(now),
            updated_at: now,
        };

        self.db
            .write_tx(|tx| store::upsert_event_rule_in_tx(tx, &rule))?;
        Ok(rule)
    }

    pub fn toggle_event_rule(
        &self,
        space_id: Option<&str>,
        rule_id: &str,
        enabled: bool,
    ) -> AppResult<EventTriggerRule> {
        let space = self.resolve_space_id(space_id)?;
        let now = now_epoch();
        self.db.write_tx(|tx| {
            let mut rule = store::get_event_rule_in_tx(tx, &space, rule_id.trim())?.ok_or_else(
                || {
                    AppError::with_detail(
                        "event.rule_not_found",
                        format!("Event rule `{rule_id}` not found"),
                    )
                },
            )?;
            rule.enabled = enabled;
            rule.version += 1;
            rule.updated_at = now;
            store::upsert_event_rule_in_tx(tx, &rule)?;
            Ok(rule)
        })
    }

    pub fn delete_event_rule(&self, space_id: Option<&str>, rule_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .write_tx(|tx| store::delete_event_rule_in_tx(tx, &space, rule_id.trim()))
    }

    pub fn list_event_receipts(
        &self,
        space_id: Option<&str>,
        source_id: Option<&str>,
        limit: Option<usize>,
    ) -> AppResult<Vec<EventReceiptRecord>> {
        let space = self.resolve_space_id(space_id)?;
        let sid = source_id.map(str::trim).filter(|s| !s.is_empty());
        self.db.read_snapshot(|conn| {
            store::list_event_receipts_in_tx(conn, &space, sid, limit.unwrap_or(50))
        })
    }

    // ========================================================================
    // Inbound Event Ingestion Pipeline (Async Full D37 + Sync Deterministic Entry)
    // ========================================================================

    /// Full async entry point for `POST /api/events/inbound/:source_id` & semantic triage tests:
    /// runs signature verification, dedup, rate limiting, `causation_chain` loop guards,
    /// deterministic pre-filter, D37 strictly toolless AI triage (when needed), mid-triage CAS,
    /// local-dir check, and target dispatch.
    pub async fn ingest_raw_http_event_async(
        &self,
        source_id: &str,
        headers: &HashMap<String, String>,
        raw_body: &[u8],
        now_secs: Option<f64>,
    ) -> AppResult<IngestEventResult> {
        let now = now_secs.unwrap_or_else(now_epoch);
        let (source, parsed) = self.authenticate_and_parse_raw_http(source_id, headers, raw_body, now)?;
        match parsed {
            ParsedInboundPayload::Challenge(challenge) => Ok(IngestEventResult {
                accepted: true,
                deduplicated: false,
                rate_limited: false,
                challenge: Some(challenge),
                space_id: source.space_id,
                source_id: source.id,
                external_event_id: "url_verification".to_string(),
                dispatched_count: 0,
                llm_calls_made: 0,
                receipts: Vec::new(),
            }),
            ParsedInboundPayload::Event(envelope) => {
                self.ingest_verified_envelope_async(&source, envelope, now)
                    .await
            }
        }
    }

    /// Synchronous entry point for pure deterministic rules (`AiSemantic` fails closed here).
    pub fn ingest_raw_http_event(
        &self,
        source_id: &str,
        headers: &HashMap<String, String>,
        raw_body: &[u8],
        now_secs: Option<f64>,
    ) -> AppResult<IngestEventResult> {
        let now = now_secs.unwrap_or_else(now_epoch);
        let (source, parsed) = self.authenticate_and_parse_raw_http(source_id, headers, raw_body, now)?;
        match parsed {
            ParsedInboundPayload::Challenge(challenge) => Ok(IngestEventResult {
                accepted: true,
                deduplicated: false,
                rate_limited: false,
                challenge: Some(challenge),
                space_id: source.space_id,
                source_id: source.id,
                external_event_id: "url_verification".to_string(),
                dispatched_count: 0,
                llm_calls_made: 0,
                receipts: Vec::new(),
            }),
            ParsedInboundPayload::Event(envelope) => {
                self.ingest_verified_envelope(&source, envelope, now)
            }
        }
    }

    fn authenticate_and_parse_raw_http(
        &self,
        source_id: &str,
        headers: &HashMap<String, String>,
        raw_body: &[u8],
        now: f64,
    ) -> AppResult<(EventSourceConfig, ParsedInboundPayload)> {
        let source = self
            .db
            .read_snapshot(|conn| store::get_event_source_by_id_in_tx(conn, source_id.trim()))?
            .ok_or_else(|| {
                AppError::with_detail(
                    "event.source_not_found",
                    format!("Event source `{source_id}` not found"),
                )
            })?;

        if !source.enabled {
            return Err(AppError::with_detail(
                "event.source_disabled",
                format!("Event source `{}` is disabled", source.id),
            ));
        }

        // A276: Deleted space rejects inbound event immediately (0 runs, 0 LLM calls)
        if !self.space_exists(&source.space_id)? {
            return Err(AppError::with_detail(
                "event.space_deleted",
                format!("Space `{}` no longer exists", source.space_id),
            ));
        }

        // Verify cryptographic signature/secret strictly BEFORE parsing body
        verify_platform_signature(&source, headers, raw_body, now)?;
        let parsed = parse_platform_payload(source.platform, &source.id, raw_body)?;
        Ok((source, parsed))
    }

    /// Full async verified-envelope ingestion supporting D37 strictly toolless AI triage & causation loop guard.
    pub async fn ingest_verified_envelope_async(
        &self,
        source: &EventSourceConfig,
        envelope: InboundEventEnvelope,
        now_secs: f64,
    ) -> AppResult<IngestEventResult> {
        let Some((rules, lineage)) =
            self.run_ingress_preflight(source, &envelope, now_secs)?
        else {
            // Preflight handled early exit (dedup, rate-limit, source scope, deleted space, or no enabled rules)
            return self.reconstruct_preflight_result(source, &envelope, now_secs);
        };

        let mut receipts = Vec::with_capacity(rules.len());
        let mut dispatched_count = 0usize;
        let mut total_llm_calls = 0u32;
        let mut all_deduplicated = true;

        for rule in rules {
            let outcome = self
                .evaluate_and_dispatch_rule_async(source, &rule, &envelope, &lineage, now_secs)
                .await?;
            if outcome.dispatched {
                dispatched_count += 1;
            }
            if !outcome.deduplicated {
                all_deduplicated = false;
            }
            total_llm_calls += outcome.llm_calls;
            receipts.push(outcome.receipt);
        }

        Ok(IngestEventResult {
            accepted: true,
            deduplicated: !receipts.is_empty() && all_deduplicated,
            rate_limited: false,
            challenge: None,
            space_id: source.space_id.clone(),
            source_id: source.id.clone(),
            external_event_id: envelope.external_event_id,
            dispatched_count,
            llm_calls_made: total_llm_calls,
            receipts,
        })
    }

    /// Synchronous verified-envelope ingestion for deterministic-only callers (`AiSemantic` fails closed).
    pub fn ingest_verified_envelope(
        &self,
        source: &EventSourceConfig,
        envelope: InboundEventEnvelope,
        now_secs: f64,
    ) -> AppResult<IngestEventResult> {
        let Some((rules, lineage)) =
            self.run_ingress_preflight(source, &envelope, now_secs)?
        else {
            return self.reconstruct_preflight_result(source, &envelope, now_secs);
        };

        let mut receipts = Vec::with_capacity(rules.len());
        let mut dispatched_count = 0usize;
        let mut all_deduplicated = true;

        for rule in rules {
            let outcome =
                self.evaluate_and_dispatch_rule_sync(source, &rule, &envelope, &lineage, now_secs)?;
            if outcome.dispatched {
                dispatched_count += 1;
            }
            if !outcome.deduplicated {
                all_deduplicated = false;
            }
            receipts.push(outcome.receipt);
        }

        Ok(IngestEventResult {
            accepted: true,
            deduplicated: !receipts.is_empty() && all_deduplicated,
            rate_limited: false,
            challenge: None,
            space_id: source.space_id.clone(),
            source_id: source.id.clone(),
            external_event_id: envelope.external_event_id,
            dispatched_count,
            llm_calls_made: 0,
            receipts,
        })
    }

    /// Shared ingress preflight returning `Ok(Some((enabled_rules, host_lineage)))` when processing
    /// should continue to rule evaluation, or `Ok(None)` when early-exited (handled by `reconstruct_preflight_result`).
    fn run_ingress_preflight(
        &self,
        source: &EventSourceConfig,
        envelope: &InboundEventEnvelope,
        now_secs: f64,
    ) -> AppResult<Option<(Vec<EventTriggerRule>, HostCausationLineage)>> {
        let space_id = &source.space_id;
        let source_id = &source.id;
        let ext_id = envelope.external_event_id.trim();
        if ext_id.is_empty() {
            return Err(AppError::validation("event.missing_event_id"));
        }

        if !self.space_exists(space_id)? {
            return Ok(None);
        }

        // 1. Atomic dedup check (excludes `skipped_rate_limited` so backed-off 429 retries work cleanly)
        let existing_receipts = self.db.read_snapshot(|conn| {
            store::find_receipts_for_event_in_tx(conn, space_id, source_id, ext_id)
        })?;
        if !existing_receipts.is_empty() {
            return Ok(None);
        }

        let base_ctx_json = self.serialize_source_context(space_id, envelope, None, None);

        // 2. Token-bucket rate limiter per `(space_id, source_id)` (`A68`)
        if !self.rate_limiter.try_acquire(
            space_id,
            source_id,
            source.rate_limit_capacity,
            source.rate_limit_refill_per_min,
            now_secs,
        ) {
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                &format!("__rate_limit__:{}", uid("rl")),
                0,
                "skipped_rate_limited",
                Some("event.rate_limited"),
                Some(&format!(
                    "Token bucket exhausted for source `{source_id}` (capacity={}, refill={}/min)",
                    source.rate_limit_capacity, source.rate_limit_refill_per_min
                )),
                "deterministic_filter",
                0,
                base_ctx_json,
                None,
                "[]",
                0,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(None);
        }

        // 3. Source-level channel / sender / event-type allowlist (`A68`)
        if let FilterOutcome::Rejected {
            reason_code,
            detail,
        } = evaluate_source_scope(source, envelope)
        {
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                INGRESS_RULE_ID,
                0,
                "skipped_filter",
                Some(reason_code),
                Some(&detail),
                "deterministic_filter",
                0,
                base_ctx_json,
                None,
                "[]",
                0,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(None);
        }

        // 4. Enabled rules check
        let rules = self.db.read_snapshot(|conn| {
            store::list_event_rules_in_tx(conn, space_id, Some(source_id), true)
        })?;
        if rules.is_empty() {
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                INGRESS_RULE_ID,
                0,
                "skipped_disabled",
                Some("event.no_enabled_rules"),
                Some(&format!(
                    "No enabled rules bound to event source `{source_id}`"
                )),
                "deterministic_filter",
                0,
                base_ctx_json,
                None,
                "[]",
                0,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(None);
        }

        // 5. Reconstruct verified host causation lineage strictly from One's SQLite ledger (`T-P3-03`)
        let lineage = self.db.read_snapshot(|conn| {
            resolve_host_causation_in_tx(conn, space_id, source_id, envelope, now_secs)
        })?;
        Ok(Some((rules, lineage)))
    }

    fn reconstruct_preflight_result(
        &self,
        source: &EventSourceConfig,
        envelope: &InboundEventEnvelope,
        now_secs: f64,
    ) -> AppResult<IngestEventResult> {
        let space_id = source.space_id.clone();
        let source_id = source.id.clone();
        let ext_id = envelope.external_event_id.trim().to_string();

        if !self.space_exists(&space_id)? {
            return Ok(IngestEventResult {
                accepted: false,
                deduplicated: false,
                rate_limited: false,
                challenge: None,
                space_id,
                source_id,
                external_event_id: ext_id,
                dispatched_count: 0,
                llm_calls_made: 0,
                receipts: Vec::new(),
            });
        }

        let non_rl = self.db.read_snapshot(|conn| {
            store::find_receipts_for_event_in_tx(conn, &space_id, &source_id, &ext_id)
        })?;
        if !non_rl.is_empty() {
            // Distinguish fresh ingress skip vs true dedup hit by checking received_at match
            let is_fresh_skip = non_rl.len() == 1
                && non_rl[0].rule_id == INGRESS_RULE_ID
                && (non_rl[0].received_at - now_secs).abs() < 1e-6;
            return Ok(IngestEventResult {
                accepted: true,
                deduplicated: !is_fresh_skip,
                rate_limited: false,
                challenge: None,
                space_id,
                source_id,
                external_event_id: ext_id,
                dispatched_count: 0,
                llm_calls_made: 0,
                receipts: non_rl,
            });
        }

        // Otherwise we just recorded a `skipped_rate_limited` audit receipt
        let recent = self
            .db
            .read_snapshot(|conn| store::list_event_receipts_in_tx(conn, &space_id, Some(&source_id), 10))?;
        let rl_rec = recent
            .into_iter()
            .find(|r| r.external_event_id == ext_id && r.status == "skipped_rate_limited");
        Ok(IngestEventResult {
            accepted: false,
            deduplicated: false,
            rate_limited: true,
            challenge: None,
            space_id,
            source_id,
            external_event_id: ext_id,
            dispatched_count: 0,
            llm_calls_made: 0,
            receipts: rl_rec.into_iter().collect(),
        })
    }

    async fn evaluate_and_dispatch_rule_async(
        &self,
        source: &EventSourceConfig,
        rule: &EventTriggerRule,
        envelope: &InboundEventEnvelope,
        lineage: &HostCausationLineage,
        now_secs: f64,
    ) -> AppResult<RuleEvalOutcome> {
        let space_id = &rule.space_id;
        let source_id = &source.id;
        let ext_id = &envelope.external_event_id;
        let target_id_for_chain = rule_target_identity(rule);
        let receipt_id = uid("evrcpt");
        let ctx_json = self.serialize_source_context(
            space_id,
            envelope,
            rule.local_project_id.as_deref(),
            None,
        );
        let orig_chain_json =
            serde_json::to_string(&lineage.chain).unwrap_or_else(|_| "[]".to_string());

        // Step A: Cross-event `causation_chain` & `hop_depth` loop guard BEFORE any AI or dispatch (`T-P3-03`)!
        let (next_chain_json, next_hop_depth) = match evaluate_causation_guard(
            lineage,
            space_id,
            &rule.id,
            &rule.action_kind,
            &target_id_for_chain,
            &receipt_id,
        ) {
            LoopCheckVerdict::Allowed {
                next_chain,
                next_hop_depth,
            } => (
                serde_json::to_string(&next_chain).unwrap_or_else(|_| "[]".to_string()),
                next_hop_depth,
            ),
            LoopCheckVerdict::Blocked {
                reason_code,
                detail,
            } => {
                let st = if reason_code == "event.causation_unverified_self_echo" {
                    "skipped_suspected_self_loop"
                } else {
                    "skipped_loop_guard"
                };
                let rec = self.make_receipt(
                    space_id,
                    source_id,
                    ext_id,
                    &rule.id,
                    rule.version,
                    st,
                    Some(reason_code),
                    Some(&detail),
                    "causation_guard",
                    0,
                    ctx_json,
                    Some(&lineage.root_id),
                    &orig_chain_json,
                    lineage.hop_depth,
                    now_secs,
                );
                let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
                return Ok(RuleEvalOutcome {
                    receipt: rec,
                    dispatched: false,
                    llm_calls: 0,
                    deduplicated: false,
                });
            }
        };

        // Step B: Deterministic pre-filter & structured fields (0 LLM calls!)
        if let FilterOutcome::Rejected {
            reason_code,
            detail,
        } = evaluate_event_filter(&rule.filter, envelope)
        {
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                &rule.id,
                rule.version,
                "skipped_filter",
                Some(reason_code),
                Some(&detail),
                "deterministic_filter",
                0,
                ctx_json,
                Some(&lineage.root_id),
                &orig_chain_json,
                lineage.hop_depth,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(RuleEvalOutcome {
                receipt: rec,
                dispatched: false,
                llm_calls: 0,
                deduplicated: false,
            });
        }

        // Step C: D37 Strictly Toolless AI Semantic Triage (ONLY when `EventTriggerCondition::AiSemantic`)
        let mut llm_calls_used = 0u32;
        let mut triage_ev: Option<String> = None;
        let mut triage_dec: Option<String> = None;
        let mut triage_prov: Option<String> = None;
        let mut pre_claimed = false;
        let mut eval_path = "fixed_fields";

        if let EventTriggerCondition::AiSemantic {
            ref instruction,
            ref target_user,
            require_subject_ref,
            ref triage_identity_json,
        } = rule.condition
        {
            eval_path = "ai_semantic";

            // A95: Host MUST verify strict toolless isolation BEFORE sending ANY event text to any model!
            let Some(ref evaluator) = self.semantic_evaluator else {
                let rec = self.make_receipt(
                    space_id,
                    source_id,
                    ext_id,
                    &rule.id,
                    rule.version,
                    "skipped_toolless_unavailable",
                    Some("event.toolless_isolation_unproven"),
                    Some("Fail-closed: no verified toolless AI evaluator configured (0 bytes sent)"),
                    "ai_semantic",
                    0,
                    ctx_json,
                    Some(&lineage.root_id),
                    &orig_chain_json,
                    lineage.hop_depth,
                    now_secs,
                );
                let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
                return Ok(RuleEvalOutcome {
                    receipt: rec,
                    dispatched: false,
                    llm_calls: 0,
                    deduplicated: false,
                });
            };

            let proof = evaluator.toolless_proof();
            if !proof.verified_toolless {
                let rec = self.make_receipt(
                    space_id,
                    source_id,
                    ext_id,
                    &rule.id,
                    rule.version,
                    "skipped_toolless_unavailable",
                    Some("event.toolless_isolation_unproven"),
                    Some(&proof.reason),
                    "ai_semantic",
                    0,
                    ctx_json,
                    Some(&lineage.root_id),
                    &orig_chain_json,
                    lineage.hop_depth,
                    now_secs,
                );
                let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
                return Ok(RuleEvalOutcome {
                    receipt: rec,
                    dispatched: false,
                    llm_calls: 0,
                    deduplicated: false,
                });
            }

            // A96: Atomically claim the `(space_id, source_id, external_event_id, rule_id)` slot
            // BEFORE calling the AI model so concurrent duplicate deliveries run 0 duplicate triage turns!
            let claim_rec = EventReceiptRecord {
                receipt_id: receipt_id.clone(),
                space_id: space_id.clone(),
                source_id: source_id.clone(),
                external_event_id: ext_id.clone(),
                rule_id: rule.id.clone(),
                rule_version: rule.version,
                status: "triaging".to_string(),
                reason_code: None,
                reason_detail: None,
                evaluation_path: "ai_semantic".to_string(),
                llm_calls: 0,
                target_run_id: None,
                target_order_id: None,
                target_turn_id: None,
                source_context_json: ctx_json.clone(),
                causation_root_id: Some(lineage.root_id.clone()),
                causation_chain_json: orig_chain_json.clone(),
                hop_depth: lineage.hop_depth,
                triage_evidence: None,
                triage_decision: None,
                triage_provider_id: Some(proof.provider_id.clone()),
                received_at: now_secs,
                updated_at: now_secs,
            };
            let won_claim = self
                .db
                .write_tx(|tx| store::try_insert_receipt_in_tx(tx, &claim_rec))?;
            if !won_claim {
                let existing = self.db.read_snapshot(|conn| {
                    let list =
                        store::find_receipts_for_event_in_tx(conn, space_id, source_id, ext_id)?;
                    Ok(list.into_iter().find(|r| r.rule_id == rule.id))
                })?;
                return Ok(RuleEvalOutcome {
                    receipt: existing.unwrap_or(claim_rec),
                    dispatched: false,
                    llm_calls: 0,
                    deduplicated: true,
                });
            }
            pre_claimed = true;

            let identity: EventTriageIdentity = triage_identity_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_else(|| {
                    build_triage_identity(
                        &rule.name,
                        instruction,
                        target_user.as_deref(),
                        require_subject_ref,
                        rule.version,
                    )
                });
            let (sys_prompt, user_prompt) = build_event_triage_prompts(&identity, envelope);
            let schema = build_event_triage_json_schema();

            llm_calls_used = 1;
            let raw_resp = match evaluator
                .evaluate_semantic(&sys_prompt, &user_prompt, &schema)
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    let detail = if err.detail.is_empty() {
                        err.to_string()
                    } else {
                        err.detail.clone()
                    };
                    self.finalize_claimed_receipt(
                        space_id,
                        &receipt_id,
                        "triage_failed",
                        Some(&err.code),
                        Some(&detail),
                        Some(1),
                        None,
                        None,
                        Some(&proof.provider_id),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )?;
                    let rec = self
                        .db
                        .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, &receipt_id))?
                        .unwrap_or(claim_rec);
                    return Ok(RuleEvalOutcome {
                        receipt: rec,
                        dispatched: false,
                        llm_calls: 1,
                        deduplicated: false,
                    });
                }
            };

            let outcome = match parse_and_ground_triage_output(&raw_resp, envelope, &identity) {
                Ok(o) => o,
                Err(err) => {
                    let detail = if err.detail.is_empty() {
                        err.to_string()
                    } else {
                        err.detail.clone()
                    };
                    self.finalize_claimed_receipt(
                        space_id,
                        &receipt_id,
                        "triage_failed",
                        Some(&err.code),
                        Some(&detail),
                        Some(1),
                        None,
                        None,
                        Some(&raw_resp.provider_id),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )?;
                    let rec = self
                        .db
                        .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, &receipt_id))?
                        .unwrap_or(claim_rec);
                    return Ok(RuleEvalOutcome {
                        receipt: rec,
                        dispatched: false,
                        llm_calls: 1,
                        deduplicated: false,
                    });
                }
            };

            triage_ev = outcome.evidence.clone();
            triage_dec = Some(outcome.decision.as_str().to_string());
            triage_prov = Some(outcome.provider_id.clone());

            match outcome.decision {
                EventTriageDecision::Unmatched => {
                    self.finalize_claimed_receipt(
                        space_id,
                        &receipt_id,
                        "skipped_semantic_unmatched",
                        Some("event.triage_unmatched"),
                        outcome.grounding_note.as_deref(),
                        Some(1),
                        triage_ev.as_deref(),
                        triage_dec.as_deref(),
                        triage_prov.as_deref(),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )?;
                    let rec = self
                        .db
                        .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, &receipt_id))?
                        .unwrap_or(claim_rec);
                    return Ok(RuleEvalOutcome {
                        receipt: rec,
                        dispatched: false,
                        llm_calls: 1,
                        deduplicated: false,
                    });
                }
                EventTriageDecision::InsufficientInfo => {
                    let rcode = outcome
                        .grounding_note
                        .as_deref()
                        .unwrap_or("event.triage_insufficient_info");
                    self.finalize_claimed_receipt(
                        space_id,
                        &receipt_id,
                        "skipped_semantic_insufficient",
                        Some(rcode),
                        Some("Semantic triage returned insufficient or ungrounded evidence; target dispatch paused"),
                        Some(1),
                        triage_ev.as_deref(),
                        triage_dec.as_deref(),
                        triage_prov.as_deref(),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )?;
                    let rec = self
                        .db
                        .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, &receipt_id))?
                        .unwrap_or(claim_rec);
                    return Ok(RuleEvalOutcome {
                        receipt: rec,
                        dispatched: false,
                        llm_calls: 1,
                        deduplicated: false,
                    });
                }
                EventTriageDecision::Matched => {
                    // A96 & A68: Mid-triage CAS re-check! If the user disabled, deleted, or modified
                    // the rule while AI triage was running, the stale triage result MUST NOT dispatch!
                    let live_rule = self
                        .db
                        .read_snapshot(|c| store::get_event_rule_in_tx(c, space_id, &rule.id))?;
                    let still_valid = live_rule
                        .as_ref()
                        .is_some_and(|lr| lr.enabled && lr.version == rule.version)
                        && self.space_exists(space_id)?;
                    if !still_valid {
                        self.finalize_claimed_receipt(
                            space_id,
                            &receipt_id,
                            "skipped_rule_changed",
                            Some("event.rule_changed_during_triage"),
                            Some("Rule was disabled, deleted, or edited during AI triage; stale triage result discarded"),
                            Some(1),
                            triage_ev.as_deref(),
                            triage_dec.as_deref(),
                            triage_prov.as_deref(),
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )?;
                        let rec = self
                            .db
                            .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, &receipt_id))?
                            .unwrap_or(claim_rec);
                        return Ok(RuleEvalOutcome {
                            receipt: rec,
                            dispatched: false,
                            llm_calls: 1,
                            deduplicated: false,
                        });
                    }
                }
            }
        }

        let mut outcome = self.finalize_and_dispatch_matched_rule(
            source,
            rule,
            envelope,
            &receipt_id,
            pre_claimed,
            eval_path,
            llm_calls_used,
            triage_ev.as_deref(),
            triage_dec.as_deref(),
            triage_prov.as_deref(),
            &lineage.root_id,
            &next_chain_json,
            next_hop_depth,
            now_secs,
        )?;
        outcome.llm_calls = llm_calls_used;
        Ok(outcome)
    }

    fn evaluate_and_dispatch_rule_sync(
        &self,
        source: &EventSourceConfig,
        rule: &EventTriggerRule,
        envelope: &InboundEventEnvelope,
        lineage: &HostCausationLineage,
        now_secs: f64,
    ) -> AppResult<RuleEvalOutcome> {
        let space_id = &rule.space_id;
        let source_id = &source.id;
        let ext_id = &envelope.external_event_id;
        let target_id_for_chain = rule_target_identity(rule);
        let receipt_id = uid("evrcpt");
        let ctx_json = self.serialize_source_context(
            space_id,
            envelope,
            rule.local_project_id.as_deref(),
            None,
        );
        let orig_chain_json =
            serde_json::to_string(&lineage.chain).unwrap_or_else(|_| "[]".to_string());

        let (next_chain_json, next_hop_depth) = match evaluate_causation_guard(
            lineage,
            space_id,
            &rule.id,
            &rule.action_kind,
            &target_id_for_chain,
            &receipt_id,
        ) {
            LoopCheckVerdict::Allowed {
                next_chain,
                next_hop_depth,
            } => (
                serde_json::to_string(&next_chain).unwrap_or_else(|_| "[]".to_string()),
                next_hop_depth,
            ),
            LoopCheckVerdict::Blocked {
                reason_code,
                detail,
            } => {
                let st = if reason_code == "event.causation_unverified_self_echo" {
                    "skipped_suspected_self_loop"
                } else {
                    "skipped_loop_guard"
                };
                let rec = self.make_receipt(
                    space_id,
                    source_id,
                    ext_id,
                    &rule.id,
                    rule.version,
                    st,
                    Some(reason_code),
                    Some(&detail),
                    "causation_guard",
                    0,
                    ctx_json,
                    Some(&lineage.root_id),
                    &orig_chain_json,
                    lineage.hop_depth,
                    now_secs,
                );
                let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
                return Ok(RuleEvalOutcome {
                    receipt: rec,
                    dispatched: false,
                    llm_calls: 0,
                    deduplicated: false,
                });
            }
        };

        if let FilterOutcome::Rejected {
            reason_code,
            detail,
        } = evaluate_event_filter(&rule.filter, envelope)
        {
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                &rule.id,
                rule.version,
                "skipped_filter",
                Some(reason_code),
                Some(&detail),
                "deterministic_filter",
                0,
                ctx_json,
                Some(&lineage.root_id),
                &orig_chain_json,
                lineage.hop_depth,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(RuleEvalOutcome {
                receipt: rec,
                dispatched: false,
                llm_calls: 0,
                deduplicated: false,
            });
        }

        if let EventTriggerCondition::AiSemantic { .. } = &rule.condition {
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                &rule.id,
                rule.version,
                "pending_semantic_triage",
                Some("event.toolless_semantic_evaluator_unavailable"),
                Some("Sync ingress cannot run async semantic triage (fail-closed)"),
                "ai_semantic",
                0,
                ctx_json,
                Some(&lineage.root_id),
                &orig_chain_json,
                lineage.hop_depth,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(RuleEvalOutcome {
                receipt: rec,
                dispatched: false,
                llm_calls: 0,
                deduplicated: false,
            });
        }

        self.finalize_and_dispatch_matched_rule(
            source,
            rule,
            envelope,
            &receipt_id,
            false,
            "fixed_fields",
            0,
            None,
            None,
            None,
            &lineage.root_id,
            &next_chain_json,
            next_hop_depth,
            now_secs,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_and_dispatch_matched_rule(
        &self,
        source: &EventSourceConfig,
        rule: &EventTriggerRule,
        envelope: &InboundEventEnvelope,
        receipt_id: &str,
        already_claimed: bool,
        evaluation_path: &str,
        llm_calls: u32,
        triage_evidence: Option<&str>,
        triage_decision: Option<&str>,
        triage_provider_id: Option<&str>,
        causation_root_id: &str,
        next_chain_json: &str,
        next_hop_depth: u32,
        now_secs: f64,
    ) -> AppResult<RuleEvalOutcome> {
        let space_id = &rule.space_id;
        let source_id = &source.id;
        let ext_id = &envelope.external_event_id;

        // D38 / A98 / A99: Local-host project directory verification (ZERO remote routing!)
        let mut resolved_local_cwd: Option<String> = None;
        if let Some(ref proj_id) = rule.local_project_id {
            match self.verify_local_project_accessible(space_id, proj_id) {
                Ok(cwd) => resolved_local_cwd = Some(cwd),
                Err(err) => {
                    let detail = if err.detail.is_empty() {
                        err.code.clone()
                    } else {
                        err.detail.clone()
                    };
                    if already_claimed {
                        self.finalize_claimed_receipt(
                            space_id,
                            receipt_id,
                            "skipped_local_dir_missing",
                            Some(&err.code),
                            Some(&detail),
                            Some(llm_calls),
                            triage_evidence,
                            triage_decision,
                            triage_provider_id,
                            None,
                            None,
                            None,
                            Some(causation_root_id),
                            Some(next_chain_json),
                            Some(next_hop_depth),
                            None,
                        )?;
                        let rec = self
                            .db
                            .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, receipt_id))?
                            .ok_or_else(|| AppError::internal("claimed receipt disappeared"))?;
                        return Ok(RuleEvalOutcome {
                            receipt: rec,
                            dispatched: false,
                            llm_calls,
                            deduplicated: false,
                        });
                    }
                    let ctx_json = self.serialize_source_context(
                        space_id,
                        envelope,
                        rule.local_project_id.as_deref(),
                        None,
                    );
                    let rec = self.make_receipt(
                        space_id,
                        source_id,
                        ext_id,
                        &rule.id,
                        rule.version,
                        "skipped_local_dir_missing",
                        Some(&err.code),
                        Some(&detail),
                        evaluation_path,
                        llm_calls,
                        ctx_json,
                        Some(causation_root_id),
                        next_chain_json,
                        next_hop_depth,
                        now_secs,
                    );
                    let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
                    return Ok(RuleEvalOutcome {
                        receipt: rec,
                        dispatched: false,
                        llm_calls,
                        deduplicated: false,
                    });
                }
            }
        }

        let enriched_ctx_json = self.serialize_source_context(
            space_id,
            envelope,
            rule.local_project_id.as_deref(),
            resolved_local_cwd.as_deref(),
        );

        // Concurrency cap (`A68`)
        let (src_active, rule_active) = self.db.read_snapshot(|conn| {
            let s = store::count_active_runs_for_rule_in_tx(conn, space_id, source_id, None)?;
            let r = store::count_active_runs_for_rule_in_tx(conn, space_id, source_id, Some(&rule.id))?;
            Ok((s, r))
        })?;
        if src_active >= source.max_concurrent_runs || rule_active >= rule.max_concurrent_runs {
            let detail = format!(
                "Active runs exceeded concurrency cap (source={}/{}, rule={}/{})",
                src_active, source.max_concurrent_runs, rule_active, rule.max_concurrent_runs
            );
            if already_claimed {
                self.finalize_claimed_receipt(
                    space_id,
                    receipt_id,
                    "skipped_concurrency_cap",
                    Some("event.concurrency_limit_reached"),
                    Some(&detail),
                    Some(llm_calls),
                    triage_evidence,
                    triage_decision,
                    triage_provider_id,
                    None,
                    None,
                    None,
                    Some(causation_root_id),
                    Some(next_chain_json),
                    Some(next_hop_depth),
                    Some(&enriched_ctx_json),
                )?;
                let rec = self
                    .db
                    .read_snapshot(|c| store::get_receipt_by_id_in_tx(c, space_id, receipt_id))?
                    .ok_or_else(|| AppError::internal("claimed receipt disappeared"))?;
                return Ok(RuleEvalOutcome {
                    receipt: rec,
                    dispatched: false,
                    llm_calls,
                    deduplicated: false,
                });
            }
            let rec = self.make_receipt(
                space_id,
                source_id,
                ext_id,
                &rule.id,
                rule.version,
                "skipped_concurrency_cap",
                Some("event.concurrency_limit_reached"),
                Some(&detail),
                evaluation_path,
                llm_calls,
                enriched_ctx_json,
                Some(causation_root_id),
                next_chain_json,
                next_hop_depth,
                now_secs,
            );
            let _ = self.db.write_tx(|tx| store::try_insert_receipt_in_tx(tx, &rec));
            return Ok(RuleEvalOutcome {
                receipt: rec,
                dispatched: false,
                llm_calls,
                deduplicated: false,
            });
        }

        // Atomic slot claim for deterministic rules (`already_claimed == false`)
        if !already_claimed {
            let initial_rec = EventReceiptRecord {
                receipt_id: receipt_id.to_string(),
                space_id: space_id.clone(),
                source_id: source_id.clone(),
                external_event_id: ext_id.clone(),
                rule_id: rule.id.clone(),
                rule_version: rule.version,
                status: "dispatched".to_string(),
                reason_code: None,
                reason_detail: None,
                evaluation_path: evaluation_path.to_string(),
                llm_calls,
                target_run_id: None,
                target_order_id: None,
                target_turn_id: None,
                source_context_json: enriched_ctx_json.clone(),
                causation_root_id: Some(causation_root_id.to_string()),
                causation_chain_json: next_chain_json.to_string(),
                hop_depth: next_hop_depth,
                triage_evidence: triage_evidence.map(str::to_string),
                triage_decision: triage_decision.map(str::to_string),
                triage_provider_id: triage_provider_id.map(str::to_string),
                received_at: now_secs,
                updated_at: now_secs,
            };
            let claimed = self
                .db
                .write_tx(|tx| store::try_insert_receipt_in_tx(tx, &initial_rec))?;
            if !claimed {
                let existing = self.db.read_snapshot(|conn| {
                    let list =
                        store::find_receipts_for_event_in_tx(conn, space_id, source_id, ext_id)?;
                    Ok(list.into_iter().find(|r| r.rule_id == rule.id))
                })?;
                return Ok(RuleEvalOutcome {
                    receipt: existing.unwrap_or(initial_rec),
                    dispatched: false,
                    llm_calls: 0,
                    deduplicated: true,
                });
            }
        }

        // Dispatch D19 target strictly on THIS local host (`D38`, `A45`, `A70`, `A98`)
        let req_id = format!("evt:{space_id}:{source_id}:{ext_id}:{}", rule.id);
        let mut target_run_id: Option<String> = None;
        let mut target_order_id: Option<String> = None;
        let mut target_turn_id: Option<String> = None;
        let mut err_code: Option<String> = None;
        let mut err_detail: Option<String> = None;

        match rule.action_kind.as_str() {
            "workflow" => {
                if let Some(ref wf_id) = rule.workflow_id {
                    match self.workflows.start_workflow_run(
                        StartWorkflowRunInput {
                            space_id: Some(space_id.clone()),
                            workflow_id: wf_id.clone(),
                            trigger_label: Some(format!(
                                "外部事件 ({}/{})",
                                source.platform.as_str(),
                                rule.name
                            )),
                            partial: None,
                            initial_input: Some(enriched_ctx_json.clone()),
                            request_id: Some(req_id),
                            ..Default::default()
                        },
                        next_hop_depth,
                    ) {
                        Ok(run) => target_run_id = Some(run.id),
                        Err(err) => {
                            err_code = Some(err.code.clone());
                            err_detail = Some(if err.detail.is_empty() {
                                err.to_string()
                            } else {
                                err.detail
                            });
                        }
                    }
                } else {
                    err_code = Some("event.workflow_id_missing".to_string());
                    err_detail = Some("Rule action_kind=workflow missing workflow_id".to_string());
                }
            }
            "agent_instruction" => {
                if let Some(ref agent_id) = rule.agent_id {
                    match self.dispatch_agent_event(
                        space_id,
                        rule,
                        agent_id,
                        ext_id,
                        &enriched_ctx_json,
                    ) {
                        Ok(tid) => target_turn_id = Some(tid),
                        Err(err) => {
                            err_code = Some(err.code.clone());
                            err_detail = Some(err.to_string());
                        }
                    }
                } else {
                    err_code = Some("event.agent_id_missing".to_string());
                    err_detail = Some("Rule missing target agent_id".to_string());
                }
            }
            "create_task" => {
                match self.dispatch_create_task_event(space_id, rule, envelope, &req_id) {
                    Ok((oid, rid)) => {
                        target_order_id = Some(oid);
                        target_run_id = rid;
                    }
                    Err(err) => {
                        err_code = Some(err.code.clone());
                        err_detail = Some(err.to_string());
                    }
                }
            }
            other => {
                err_code = Some("event.invalid_action_kind".to_string());
                err_detail = Some(format!("Unsupported action_kind `{other}`"));
            }
        }

        let final_status = if err_code.is_some() {
            "failed"
        } else {
            "dispatched"
        };
        self.finalize_claimed_receipt(
            space_id,
            receipt_id,
            final_status,
            err_code.as_deref(),
            err_detail.as_deref(),
            Some(llm_calls),
            triage_evidence,
            triage_decision,
            triage_provider_id,
            target_run_id.as_deref(),
            target_order_id.as_deref(),
            target_turn_id.as_deref(),
            Some(causation_root_id),
            Some(next_chain_json),
            Some(next_hop_depth),
            Some(&enriched_ctx_json),
        )?;

        let final_rec = self
            .db
            .read_snapshot(|conn| store::get_receipt_by_id_in_tx(conn, space_id, receipt_id))?
            .ok_or_else(|| AppError::internal("event receipt missing after finalize"))?;
        Ok(RuleEvalOutcome {
            receipt: final_rec,
            dispatched: err_code.is_none(),
            llm_calls,
            deduplicated: false,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_claimed_receipt(
        &self,
        _space_id: &str,
        receipt_id: &str,
        status: &str,
        reason_code: Option<&str>,
        reason_detail: Option<&str>,
        llm_calls: Option<u32>,
        triage_evidence: Option<&str>,
        triage_decision: Option<&str>,
        triage_provider_id: Option<&str>,
        target_run_id: Option<&str>,
        target_order_id: Option<&str>,
        target_turn_id: Option<&str>,
        causation_root_id: Option<&str>,
        causation_chain_json: Option<&str>,
        hop_depth: Option<u32>,
        source_context_json: Option<&str>,
    ) -> AppResult<()> {
        let now = now_epoch();
        self.db.write_tx(|tx| {
            store::finalize_receipt_in_tx(
                tx,
                receipt_id,
                status,
                reason_code,
                reason_detail,
                llm_calls,
                triage_evidence,
                triage_decision,
                triage_provider_id,
                target_run_id,
                target_order_id,
                target_turn_id,
                causation_root_id,
                causation_chain_json,
                hop_depth,
                source_context_json,
                now,
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn make_receipt(
        &self,
        space_id: &str,
        source_id: &str,
        external_event_id: &str,
        rule_id: &str,
        rule_version: i64,
        status: &str,
        reason_code: Option<&str>,
        reason_detail: Option<&str>,
        evaluation_path: &str,
        llm_calls: u32,
        source_context_json: String,
        causation_root_id: Option<&str>,
        causation_chain_json: &str,
        hop_depth: u32,
        now_secs: f64,
    ) -> EventReceiptRecord {
        EventReceiptRecord {
            receipt_id: uid("evrcpt"),
            space_id: space_id.to_string(),
            source_id: source_id.to_string(),
            external_event_id: external_event_id.to_string(),
            rule_id: rule_id.to_string(),
            rule_version,
            status: status.to_string(),
            reason_code: reason_code.map(str::to_string),
            reason_detail: reason_detail.map(str::to_string),
            evaluation_path: evaluation_path.to_string(),
            llm_calls,
            target_run_id: None,
            target_order_id: None,
            target_turn_id: None,
            source_context_json,
            causation_root_id: causation_root_id.map(str::to_string),
            causation_chain_json: causation_chain_json.to_string(),
            hop_depth,
            triage_evidence: None,
            triage_decision: None,
            triage_provider_id: None,
            received_at: now_secs,
            updated_at: now_secs,
        }
    }

    // ========================================================================
    // Post-Confirmation Writeback Pipeline (`D33`, `A75`, `A98`, `T-P3-03`)
    // ========================================================================

    /// Prepare a writeback draft bound to an inbound event receipt & its verified `causation_chain`.
    pub fn prepare_event_writeback(
        &self,
        input: PrepareEventWritebackInput,
    ) -> AppResult<EventWritebackRecord> {
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let draft_body = input.draft_body.trim();
        if draft_body.is_empty() {
            return Err(AppError::validation("event.writeback_body_empty"));
        }
        let receipt = self
            .db
            .read_snapshot(|conn| {
                store::get_receipt_by_id_in_tx(conn, &space, input.receipt_id.trim())
            })?
            .ok_or_else(|| {
                AppError::with_detail(
                    "event.receipt_not_found",
                    format!("Event receipt `{}` not found", input.receipt_id),
                )
            })?;
        let source = self
            .db
            .read_snapshot(|conn| store::get_event_source_by_id_in_tx(conn, &receipt.source_id))?
            .ok_or_else(|| {
                AppError::with_detail(
                    "event.source_not_found",
                    format!("Event source `{}` not found", receipt.source_id),
                )
            })?;
        let rule = self
            .db
            .read_snapshot(|conn| store::get_event_rule_in_tx(conn, &space, &receipt.rule_id))?;
        let src_ctx: Option<EventSourceContext> =
            serde_json::from_str(&receipt.source_context_json).ok();

        let plugin_id = clean_opt(input.plugin_id)
            .or_else(|| rule.as_ref().and_then(|r| r.writeback_plugin_id.clone()))
            .or(source.plugin_id.clone())
            .ok_or_else(|| AppError::validation("event.writeback_plugin_required"))?;
        let capability_id = clean_opt(input.capability_id)
            .or_else(|| rule.as_ref().and_then(|r| r.writeback_capability_id.clone()))
            .ok_or_else(|| AppError::validation("event.writeback_capability_required"))?;

        let target_channel_id = clean_opt(input.target_channel_id)
            .or_else(|| rule.as_ref().and_then(|r| r.writeback_target_channel.clone()))
            .or_else(|| src_ctx.as_ref().and_then(|c| c.channel_id.clone()));
        let reply_to_message_id = clean_opt(input.reply_to_message_id)
            .or_else(|| src_ctx.as_ref().and_then(|c| c.message_id.clone()));
        if input.require_reply_reference && reply_to_message_id.is_none() {
            return Err(AppError::with_detail(
                "event.writeback_missing_reply_ref",
                "Reply-to-trigger mode requires a valid reply_to_message_id reference; please supply one before sending (0 messages sent)",
            ));
        }
        let ticket_id = clean_opt(input.ticket_id)
            .or_else(|| src_ctx.as_ref().and_then(|c| c.ticket_id.clone()));

        let target_key = compute_writeback_target_key(
            ticket_id.as_deref(),
            target_channel_id.as_deref(),
            reply_to_message_id.as_deref(),
            draft_body,
        );
        let now = now_epoch();
        let wb = EventWritebackRecord {
            writeback_id: uid("evwb"),
            space_id: space,
            receipt_id: receipt.receipt_id,
            run_id: clean_opt(input.run_id).or(receipt.target_run_id),
            source_id: receipt.source_id,
            platform: source.platform,
            plugin_id,
            capability_id,
            target_channel_id,
            reply_to_message_id,
            ticket_id,
            draft_revision: 1,
            draft_body: draft_body.to_string(),
            draft_target_key: target_key,
            status: "pending_confirm".to_string(),
            external_receipt_id: None,
            error: None,
            causation_root_id: receipt.causation_root_id,
            causation_chain_json: receipt.causation_chain_json,
            hop_depth: receipt.hop_depth,
            created_at: now,
            updated_at: now,
        };
        self.db
            .write_tx(|tx| store::insert_writeback_in_tx(tx, &wb))?;
        Ok(wb)
    }

    pub fn revise_event_writeback(
        &self,
        input: ReviseEventWritebackInput,
    ) -> AppResult<EventWritebackRecord> {
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let new_body = input.draft_body.trim();
        if new_body.is_empty() {
            return Err(AppError::validation("event.writeback_body_empty"));
        }
        let now = now_epoch();
        self.db.write_tx(|tx| {
            let mut wb = store::get_writeback_in_tx(tx, &space, input.writeback_id.trim())?
                .ok_or_else(|| {
                    AppError::with_detail(
                        "event.writeback_not_found",
                        format!("Event writeback `{}` not found", input.writeback_id),
                    )
                })?;
            if wb.status == "confirmed_sent" {
                return Err(AppError::conflict("event.writeback_already_sent"));
            }
            if wb.draft_revision != input.expected_draft_revision {
                return Err(AppError::with_detail(
                    "event.writeback_stale_draft",
                    format!(
                        "expected={},actual={}",
                        input.expected_draft_revision, wb.draft_revision
                    ),
                ));
            }
            if let Some(tid) = clean_opt(input.ticket_id.clone()) {
                wb.ticket_id = Some(tid);
            }
            if let Some(ch) = clean_opt(input.target_channel_id.clone()) {
                wb.target_channel_id = Some(ch);
            }
            wb.draft_body = new_body.to_string();
            wb.draft_revision += 1;
            wb.draft_target_key = compute_writeback_target_key(
                wb.ticket_id.as_deref(),
                wb.target_channel_id.as_deref(),
                wb.reply_to_message_id.as_deref(),
                &wb.draft_body,
            );
            wb.status = "pending_confirm".to_string();
            wb.error = None;
            wb.updated_at = now;
            store::update_writeback_draft_in_tx(tx, &wb)?;
            Ok(wb)
        })
    }

    pub async fn confirm_and_send_event_writeback(
        &self,
        input: ConfirmEventWritebackInput,
    ) -> AppResult<EventWritebackRecord> {
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let wb = self
            .db
            .read_snapshot(|conn| store::get_writeback_in_tx(conn, &space, input.writeback_id.trim()))?
            .ok_or_else(|| {
                AppError::with_detail(
                    "event.writeback_not_found",
                    format!("Event writeback `{}` not found", input.writeback_id),
                )
            })?;

        if wb.status == "confirmed_sent" {
            if wb.draft_revision == input.expected_draft_revision {
                return Ok(wb);
            }
            return Err(AppError::conflict("event.writeback_already_sent"));
        }

        if wb.draft_revision != input.expected_draft_revision {
            return Err(AppError::with_detail(
                "event.writeback_stale_draft",
                format!(
                    "expected={},actual={}",
                    input.expected_draft_revision, wb.draft_revision
                ),
            ));
        }
        if let Some(ref exp_key) = input
            .expected_target_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if *exp_key != wb.draft_target_key {
                return Err(AppError::with_detail(
                    "event.writeback_stale_draft",
                    "Target ticket/channel or draft body changed since preview",
                ));
            }
        }

        if !self.space_exists(&space)? {
            return Err(AppError::with_detail(
                "event.space_deleted",
                format!("Space `{space}` no longer exists"),
            ));
        }

        let idem_key = format!("evwb:{}:rev{}", wb.writeback_id, wb.draft_revision);
        let args = json!({
            "platform": wb.platform.as_str(),
            "source_id": wb.source_id,
            "receipt_id": wb.receipt_id,
            "run_id": wb.run_id,
            "writeback_id": wb.writeback_id,
            "channel_id": wb.target_channel_id,
            "reply_to_message_id": wb.reply_to_message_id,
            "ticket_id": wb.ticket_id,
            "body": wb.draft_body,
            "idempotency_key": idem_key,
        });

        let invoke_res = self
            .plugins
            .invoke_via_gateway_with_context(
                Some(&space),
                "workflow_engine",
                &wb.capability_id,
                args,
                Some(idem_key.as_str()),
                None,
                None,
                true,
            )
            .await;

        let now = now_epoch();
        match invoke_res {
            Ok(GatewayInvocationResponse::Completed {
                operation_id,
                result_text,
                ..
            }) => {
                let ext_receipt = serde_json::from_str::<Value>(&result_text)
                    .ok()
                    .and_then(|v| {
                        v.get("receipt_id")
                            .or_else(|| v.get("comment_id"))
                            .or_else(|| v.get("message_id"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or(operation_id);
                let mut updated = wb.clone();
                updated.status = "confirmed_sent".to_string();
                updated.external_receipt_id = Some(ext_receipt);
                updated.error = None;
                updated.updated_at = now;
                self.db
                    .write_tx(|tx| store::update_writeback_draft_in_tx(tx, &updated))?;
                Ok(updated)
            }
            Ok(GatewayInvocationResponse::Accepted { operation_id, .. }) => {
                let mut updated = wb.clone();
                updated.status = "confirmed_sent".to_string();
                updated.external_receipt_id = Some(operation_id);
                updated.error = None;
                updated.updated_at = now;
                self.db
                    .write_tx(|tx| store::update_writeback_draft_in_tx(tx, &updated))?;
                Ok(updated)
            }
            Ok(other) => {
                let detail = format!("External writeback plugin did not complete: {other:?}");
                let mut failed = wb.clone();
                failed.status = "failed".to_string();
                failed.error = Some(detail.clone());
                failed.updated_at = now;
                let _ = self
                    .db
                    .write_tx(|tx| store::update_writeback_draft_in_tx(tx, &failed));
                Err(AppError::with_detail("event.writeback_failed", detail))
            }
            Err(err) => {
                let mut failed = wb.clone();
                failed.status = "failed".to_string();
                failed.error = Some(err.to_string());
                failed.updated_at = now;
                let _ = self
                    .db
                    .write_tx(|tx| store::update_writeback_draft_in_tx(tx, &failed));
                Err(err)
            }
        }
    }

    pub fn list_event_writebacks(
        &self,
        space_id: Option<&str>,
        receipt_id: Option<&str>,
    ) -> AppResult<Vec<EventWritebackRecord>> {
        let space = self.resolve_space_id(space_id)?;
        let rid = receipt_id.map(str::trim).filter(|s| !s.is_empty());
        self.db
            .read_snapshot(|conn| store::list_writebacks_in_tx(conn, &space, rid))
    }

    // ========================================================================
    // Internal Guards & Dispatch Helpers
    // ========================================================================

    fn space_exists(&self, space_id: &str) -> AppResult<bool> {
        self.db.read_snapshot(|conn| {
            let exists: bool = conn
                .query_row(
                    "SELECT 1 FROM spaces WHERE id = ?1",
                    params![space_id],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            Ok(exists)
        })
    }

    fn verify_local_project_accessible(
        &self,
        space_id: &str,
        workspace_id: &str,
    ) -> AppResult<String> {
        let row: Option<(String, String)> = self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT name, cwd FROM workspaces WHERE id = ?1 AND space_id = ?2",
                params![workspace_id, space_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(AppError::from)
        })?;
        let Some((ws_name, cwd)) = row else {
            return Err(AppError::with_detail(
                "event.local_project_not_found",
                format!(
                    "Local project `{workspace_id}` was not found in space `{space_id}` (zero cross-device dispatch)"
                ),
            ));
        };
        let trimmed = cwd.trim();
        if trimmed.is_empty() || !Path::new(trimmed).is_dir() {
            return Err(AppError::with_detail(
                "event.local_project_inaccessible",
                format!(
                    "Local project `{ws_name}` directory `{trimmed}` is missing or inaccessible on this host; retained locally without routing to remote devices"
                ),
            ));
        }
        Ok(trimmed.to_string())
    }

    fn serialize_source_context(
        &self,
        space_id: &str,
        env: &InboundEventEnvelope,
        local_project_id: Option<&str>,
        local_project_cwd: Option<&str>,
    ) -> String {
        let ctx = EventSourceContext {
            space_id: space_id.to_string(),
            platform: env.platform,
            source_id: env.source_id.clone(),
            external_event_id: env.external_event_id.clone(),
            event_type: env.event_type.clone(),
            channel_id: env.channel_id.clone(),
            message_id: env.message_id.clone(),
            sender_id: env.sender_id.clone(),
            sender_name: env.sender_name.clone(),
            ticket_id: env.ticket_id.clone(),
            project_key: env.project_key.clone(),
            text: env.text.clone(),
            fields: env.fields.clone(),
            local_project_id: local_project_id.map(str::to_string),
            local_project_cwd: local_project_cwd.map(str::to_string),
        };
        serde_json::to_string(&ctx).unwrap_or_else(|_| "{}".to_string())
    }

    fn dispatch_agent_event(
        &self,
        space_id: &str,
        rule: &EventTriggerRule,
        agent_id: &str,
        ext_id: &str,
        source_ctx_json: &str,
    ) -> AppResult<String> {
        let agent_name: Option<String> = self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT name FROM agents WHERE id = ?1 AND ephemeral_order_id = ''",
                params![agent_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(AppError::from)
        })?;
        let Some(live_name) = agent_name else {
            return Err(AppError::with_detail(
                "event.agent_not_found",
                format!("Target agent `{agent_id}` does not exist"),
            ));
        };
        let instruction = rule
            .instruction_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("处理入站外部事件")
            .to_string();
        if let Some(ref disp) = self.dispatcher {
            let out = disp.dispatch_agent_instruction(ScheduledAgentInstructionRequest {
                space_id: space_id.to_string(),
                schedule_id: rule.id.clone(),
                fire_key: ext_id.to_string(),
                agent_id: agent_id.to_string(),
                agent_name: live_name,
                instruction,
                period_input: source_ctx_json.to_string(),
                delivery_note: rule.writeback_target_channel.clone().unwrap_or_default(),
            })?;
            return Ok(out.turn_id);
        }
        Ok(uid("evturn"))
    }

    fn dispatch_create_task_event(
        &self,
        space_id: &str,
        rule: &EventTriggerRule,
        envelope: &InboundEventEnvelope,
        idem_key: &str,
    ) -> AppResult<(String, Option<String>)> {
        let base_title = rule
            .task_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&rule.name);
        let title = if let Some(ref tid) = envelope.ticket_id {
            format!("{base_title} [{tid}]")
        } else {
            base_title.to_string()
        };
        let project_id = rule
            .task_project_id
            .clone()
            .or_else(|| rule.local_project_id.clone())
            .unwrap_or_default();
        let brief = format!("外部事件 `{}`: {}", envelope.external_event_id, envelope.text);

        if let Some(ref disp) = self.dispatcher {
            let out = disp.dispatch_create_task(ScheduledCreateTaskRequest {
                space_id: space_id.to_string(),
                schedule_id: rule.id.clone(),
                fire_key: envelope.external_event_id.clone(),
                idempotency_key: idem_key.to_string(),
                title,
                brief,
                project_id,
                project_name: String::new(),
                assignee_agent_id: rule.task_assignee_id.clone(),
                period_input: envelope.external_event_id.clone(),
            })?;
            return Ok((out.order_id, out.run_id));
        }

        let now = now_epoch();
        let new_id = uid("ord_evt");
        let assignee = rule.task_assignee_id.clone().unwrap_or_default();
        self.db.write_tx(|tx| {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM work_orders WHERE space_id = ?1 AND raw_input = ?2 LIMIT 1",
                    params![space_id, idem_key],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(oid) = existing {
                return Ok((oid, None));
            }
            tx.execute(
                "INSERT INTO work_orders (
                    id, space_id, title, brief, root_workspace_id, source_room_id,
                    status, parent_agent_id, parent_order_id, raw_input, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, '', 'pending_approval', ?6, '', ?7, ?8, ?8)",
                params![
                    new_id,
                    space_id,
                    title,
                    brief,
                    project_id,
                    assignee,
                    idem_key,
                    now
                ],
            )?;
            Ok((new_id.clone(), None))
        })
    }
}

fn rule_target_identity(rule: &EventTriggerRule) -> String {
    match rule.action_kind.as_str() {
        "workflow" => rule.workflow_id.clone().unwrap_or_default(),
        "agent_instruction" => rule.agent_id.clone().unwrap_or_default(),
        "create_task" => rule
            .task_project_id
            .clone()
            .or_else(|| rule.task_title.clone())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

pub fn compute_writeback_target_key(
    ticket_id: Option<&str>,
    channel_id: Option<&str>,
    reply_to_message_id: Option<&str>,
    body: &str,
) -> String {
    let material = format!(
        "ticket={}\nchannel={}\nreply={}\nbody={}",
        ticket_id.unwrap_or("").trim(),
        channel_id.unwrap_or("").trim(),
        reply_to_message_id.unwrap_or("").trim(),
        body.trim()
    );
    sha256_hex(material.as_bytes())
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn clean_str_list(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let t = item.trim();
        if !t.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    out
}
