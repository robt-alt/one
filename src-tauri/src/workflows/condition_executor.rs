//! Standalone `NodeExecutor` for `NodeKind::Condition` (D82 / A260 / A261).
//!
//! Responsibilities:
//! 1. **Restricted Deterministic Rule Engine (`ConditionMode::FixedRule`)**:
//!    - Parses & validates a restricted safe boolean expression grammar at save/compile time
//!      (supporting `==`, `!=`, `>`, `>=`, `<`, `<=`, `contains`, `not_contains`, `starts_with`,
//!      `ends_with`, `matches` regex, `exists(field)`, `&&`, `||`, `!`, parentheses — ZERO
//!      arbitrary script evaluation).
//!    - Evaluates declared non-default routes in priority order with **0 LLM calls**.
//!    - Selects the explicit `is_default` route ONLY when no non-default route matches.
//! 2. **Controlled AI Semantic Evaluator (`ConditionMode::AiSemantic`)**:
//!    - Submits the full declared route catalog + authorized inputs to an injectable
//!      `SemanticConditionEvaluator` (defaulting to a controlled read-only One provider turn with
//!      a fact-first JSON schema).
//!    - Host guardrails strictly verify the returned `route_id`:
//!      - Unknown/hallucinated `route_id` -> NEVER dispatches downstream, opens a `Decision` wait!
//!      - `InsufficientInfo` -> NEVER silently falls back to default, opens a `Decision` wait!
//!      - `NoMatch` -> selects `is_default` ONLY if configured, otherwise opens a `Decision` wait!

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};

use crate::domain::agent::Agent;
use crate::domain::room::{HuddleContextScope, Room};
use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{
    decode_strict_str, AttemptResult, ConditionMode, ConditionRouteSpec, ConditionRuleExpr,
    ConditionSpec, InitialValue, Inputs, MaterialVersion, NodeSpec, Observed, OutputOrigin,
    Purpose, RouteSelection, RuleOp, RuleValue, WaitScope, V1,
};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::registry::{adapter_capabilities, resolve_default_admin_provider};
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::paths::default_workspace_dir;

/// Structured semantic routing verdict returned by [`SemanticConditionEvaluator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemanticRouteVerdict {
    /// Model selected one route ID (host still validates it against declared `routes`!).
    Selected {
        route_id: String,
        rationale: Option<String>,
        turn_id: Option<String>,
    },
    /// Model explicitly concluded NONE of the non-default routes match (`A261`: eligible for default).
    NoMatch {
        rationale: Option<String>,
        turn_id: Option<String>,
    },
    /// Inputs lacked sufficient evidence (`A261`: MUST NOT fall back to default; ask user!).
    InsufficientInfo {
        missing_detail: String,
        turn_id: Option<String>,
    },
}

/// Pluggable semantic condition evaluation port (real controlled provider in prod, injectable in tests).
pub trait SemanticConditionEvaluator: Send + Sync {
    fn evaluate<'a>(
        &'a self,
        ctx: &'a NodeContext,
        spec: &'a ConditionSpec,
    ) -> BoxFuture<'a, AppResult<SemanticRouteVerdict>>;
}

/// Production semantic evaluator running a read-only controlled provider turn with a strict
/// autoregressive fact-first schema (`evidence_facts` -> `decision` -> `route_id`).
pub struct ProviderSemanticConditionEvaluator {
    db: Database,
    sidecar: Option<BuiltinSidecarManager>,
    runtime_dir: Option<PathBuf>,
}

impl ProviderSemanticConditionEvaluator {
    pub fn new(
        db: Database,
        sidecar: Option<BuiltinSidecarManager>,
        runtime_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            db,
            sidecar,
            runtime_dir,
        }
    }
}

impl SemanticConditionEvaluator for ProviderSemanticConditionEvaluator {
    fn evaluate<'a>(
        &'a self,
        ctx: &'a NodeContext,
        spec: &'a ConditionSpec,
    ) -> BoxFuture<'a, AppResult<SemanticRouteVerdict>> {
        Box::pin(async move {
            let fallback_ws = default_workspace_dir();
            let settings = SettingsRepo::new(self.db.clone())
                .get(&fallback_ws)
                .ok();
            let preferred = spec
                .evaluator_harness
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("follow_global"))
                .unwrap_or_else(|| {
                    settings
                        .as_ref()
                        .map(|s| s.default_admin_provider.as_str())
                        .unwrap_or("")
                });
            let provider = resolve_default_admin_provider(preferred);
            let turn_id = uid("condturn");

            let non_default_ids: Vec<String> = spec
                .routes
                .iter()
                .filter(|r| !r.is_default)
                .map(|r| r.route_id.clone())
                .collect();
            let schema = build_semantic_condition_schema(&non_default_ids);
            let prompt = build_semantic_condition_prompt(ctx, spec);

            let synth_agent = Agent {
                id: format!("cond_eval:{}", ctx.node.node_id),
                name: "Condition Router".to_string(),
                title: "router".to_string(),
                personality: String::new(),
                avatar_emoji: "🧭".to_string(),
                avatar_color: "#2563eb".to_string(),
                provider: provider.clone(),
                model: settings
                    .as_ref()
                    .map(|s| s.default_admin_model.clone())
                    .unwrap_or_default(),
                reasoning_effort: String::new(),
                role_prompt: "You are a strict read-only workflow condition classifier. Output ONLY valid JSON matching the schema.".to_string(),
                default_cwd: fallback_ws.clone(),
                sandbox_mode: "readonly".to_string(),
                enabled_skills: Vec::new(),
                node_id: String::new(),
                ephemeral_order_id: String::new(),
                max_parallel_tasks: None,
                created_at: 0.0,
                updated_at: 0.0,
            };
            let synth_room = Room {
                id: format!("wf_cond:{}", ctx.key.run_id),
                name: ctx.node.title.clone(),
                kind: "dm".to_string(),
                chat_mode: "chief".to_string(),
                cwd: fallback_ws,
                auto_relay: false,
                max_hops: 1,
                blackboard: String::new(),
                active_goal: String::new(),
                active_goal_since_msg_id: 0,
                user_nickname: String::new(),
                avatar_emoji: "🧭".to_string(),
                avatar_color: "#2563eb".to_string(),
                avatar_url: String::new(),
                admin_enabled: false,
                admin_agent_id: String::new(),
                admin_agent: None,
                admin_provider: String::new(),
                admin_model: String::new(),
                admin_effort: String::new(),
                source_kind: "workflow_condition".to_string(),
                source_session_id: String::new(),
                space_id: ctx.space_id.clone(),
                workspace_id: String::new(),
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

            let caps = adapter_capabilities(&provider);
            let supports_schema = caps.as_ref().is_some_and(|c| c.supports_json_schema);
            let effective_local_ctx = self.sidecar.as_ref().map(|sidecar| LocalProviderContext {
                sidecar: sidecar.clone(),
                runtime_dir: self.runtime_dir.clone(),
                ollama_base_url: settings
                    .as_ref()
                    .map(|s| s.ollama_base_url.clone())
                    .unwrap_or_default(),
                builtin_default_model: settings
                    .as_ref()
                    .map(|s| s.builtin_model_id.clone())
                    .unwrap_or_default(),
                acp_agents: settings
                    .as_ref()
                    .map(|s| s.acp_agents.clone())
                    .unwrap_or_default(),
                provider_configs: settings
                    .as_ref()
                    .map(|s| s.provider_configs.clone())
                    .unwrap_or_default(),
                json_schema: supports_schema.then(|| schema.clone()),
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: None,
                persistent_slot_key: None,
            });

            let ctrl = TurnControl::standalone(turn_id.clone(), ctx.space_id.clone());
            let res = run_provider_turn_controlled(
                &provider,
                &synth_agent,
                &synth_room,
                &prompt,
                "",
                "",
                &[],
                45,
                effective_local_ctx.as_ref(),
                None,
                &ctrl,
            )
            .await;

            if !res.error.is_empty() && res.text.trim().is_empty() {
                return Ok(SemanticRouteVerdict::InsufficientInfo {
                    missing_detail: format!("Semantic evaluator error: {}", res.error),
                    turn_id: Some(turn_id),
                });
            }

            Ok(parse_semantic_verdict_json(&res.text, Some(turn_id)))
        })
    }
}

/// Standalone `NodeExecutor` for `NodeKind::Condition` (D82).
pub struct ConditionNodeExecutor {
    semantic_evaluator: Arc<dyn SemanticConditionEvaluator>,
}

impl ConditionNodeExecutor {
    pub fn new(
        db: Database,
        sidecar: Option<BuiltinSidecarManager>,
        runtime_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            semantic_evaluator: Arc::new(ProviderSemanticConditionEvaluator::new(
                db,
                sidecar,
                runtime_dir,
            )),
        }
    }

    pub fn with_semantic_evaluator(evaluator: Arc<dyn SemanticConditionEvaluator>) -> Self {
        Self {
            semantic_evaluator: evaluator,
        }
    }

    fn build_completed_outcome(
        ctx: &NodeContext,
        route: &ConditionRouteSpec,
        mode: ConditionMode,
        matched_default: bool,
        rationale: Option<String>,
        turn_id: Option<String>,
    ) -> NodeOutcome {
        let output_name = ctx
            .node
            .outputs
            .first()
            .map(|o| o.name.as_str())
            .unwrap_or("decision");
        let mut outputs = BTreeMap::new();
        outputs.insert(
            output_name.to_string(),
            MaterialVersion {
                resource_kind: "route_selection".to_string(),
                resource_id: route.route_id.clone(),
                version: format!("g{}", ctx.key.generation),
                unit_id: Some(ctx.key.node_id.clone()),
                origin: Some(OutputOrigin {
                    run_id: ctx.key.run_id.clone(),
                    node_id: ctx.key.node_id.clone(),
                    generation: ctx.key.generation,
                    attempt_id: ctx.key.attempt_id.clone(),
                    output: output_name.to_string(),
                }),
                verification_ids: Vec::new(),
            },
        );
        let mut evidence_ids = Vec::new();
        if let Some(ref tid) = turn_id {
            evidence_ids.push(format!("turn:{tid}"));
        }
        NodeOutcome::Completed(AttemptResult {
            v: V1,
            outputs,
            summary: format!(
                "Condition matched route `{}` ({}){}",
                route.route_id,
                route.label,
                if matched_default { " [default]" } else { "" }
            ),
            evidence_ids,
            route_selection: Some(RouteSelection {
                route_id: route.route_id.clone(),
                label: route.label.clone(),
                mode,
                matched_default,
                rationale,
                turn_id,
            }),
        })
    }

    fn build_decision_wait(ctx: &NodeContext, spec: &ConditionSpec, reason: &str) -> NodeOutcome {
        let mut materials = ctx.inputs.values.clone();
        materials.insert(
            "_condition_wait_reason".to_string(),
            MaterialVersion {
                resource_kind: "condition_decision_required".to_string(),
                resource_id: reason.to_string(),
                version: format!("g{}", ctx.key.generation),
                unit_id: Some(ctx.key.node_id.clone()),
                origin: None,
                verification_ids: Vec::new(),
            },
        );
        NodeOutcome::Waiting(WaitScope::Approval {
            v: V1,
            purpose: Purpose::Decision,
            actor_ids: vec!["user".to_string()],
            actions: spec.routes.iter().map(|r| r.route_id.clone()).collect(),
            node_ids: vec![ctx.key.node_id.clone()],
            materials,
            round_id: None,
            material_set_id: Some(format!("cond:{}:g{}", ctx.key.node_id, ctx.key.generation)),
        })
    }
}

impl NodeExecutor for ConditionNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Condition
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Condition(spec) = &ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_condition_spec"));
            };

            match spec.mode {
                ConditionMode::FixedRule => {
                    // A261: FixedRule evaluates 100% deterministically in-process with ZERO LLM calls!
                    let env = build_rule_eval_env(&ctx.inputs);
                    for route in &spec.routes {
                        if route.is_default {
                            continue;
                        }
                        if let Some(ref expr) = route.rule {
                            if evaluate_rule_expr(expr, &env) {
                                return Ok(Self::build_completed_outcome(
                                    &ctx,
                                    route,
                                    ConditionMode::FixedRule,
                                    false,
                                    Some("Matched deterministic fixed rule".to_string()),
                                    None,
                                ));
                            }
                        }
                    }
                    if let Some(default_route) = spec.routes.iter().find(|r| r.is_default) {
                        Ok(Self::build_completed_outcome(
                            &ctx,
                            default_route,
                            ConditionMode::FixedRule,
                            true,
                            Some("No non-default fixed rule matched; selected default route".to_string()),
                            None,
                        ))
                    } else {
                        Ok(Self::build_decision_wait(
                            &ctx,
                            spec,
                            "no_fixed_rule_matched_and_no_default",
                        ))
                    }
                }
                ConditionMode::AiSemantic => {
                    // A261: Controlled AI semantic routing with strict host validation.
                    let verdict = self.semantic_evaluator.evaluate(&ctx, spec).await?;
                    match verdict {
                        SemanticRouteVerdict::Selected {
                            route_id,
                            rationale,
                            turn_id,
                        } => {
                            let clean_id = route_id.trim();
                            // Host guardrail: verify `route_id` exists in declared non-default routes
                            // (or explicit route list). Unknown route -> NEVER dispatch downstream!
                            let matched = spec
                                .routes
                                .iter()
                                .find(|r| r.route_id == clean_id);
                            match matched {
                                Some(route) => Ok(Self::build_completed_outcome(
                                    &ctx,
                                    route,
                                    ConditionMode::AiSemantic,
                                    route.is_default,
                                    rationale,
                                    turn_id,
                                )),
                                None => Ok(Self::build_decision_wait(
                                    &ctx,
                                    spec,
                                    &format!("ai_returned_unknown_route:{clean_id}"),
                                )),
                            }
                        }
                        SemanticRouteVerdict::NoMatch { rationale, turn_id } => {
                            // A261: ONLY explicit NoMatch may select the declared default route!
                            if let Some(default_route) = spec.routes.iter().find(|r| r.is_default) {
                                Ok(Self::build_completed_outcome(
                                    &ctx,
                                    default_route,
                                    ConditionMode::AiSemantic,
                                    true,
                                    rationale.or_else(|| {
                                        Some("AI confirmed no rule matched; selected default route".to_string())
                                    }),
                                    turn_id,
                                ))
                            } else {
                                Ok(Self::build_decision_wait(
                                    &ctx,
                                    spec,
                                    "ai_no_match_and_no_default",
                                ))
                            }
                        }
                        SemanticRouteVerdict::InsufficientInfo { missing_detail, .. } => {
                            // A261: Insufficient info MUST NOT fall back to default route!
                            Ok(Self::build_decision_wait(
                                &ctx,
                                spec,
                                &format!("insufficient_info:{missing_detail}"),
                            ))
                        }
                    }
                }
            }
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            // Condition evaluation has zero external side effects; if interrupted before report
            // committed, safe to mark NotIssued for recovery according to RunConfig.recovery.mode.
            Ok(NodeObservation {
                state: Observed::NotIssued,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}

// ============================================================================
// Restricted Deterministic Rule Expression Parser & Evaluator (FixedRule)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
enum EvalVal {
    Text(String),
    Number(f64),
    Bool(bool),
}

impl EvalVal {
    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Text(s) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
            Self::Bool(_) => None,
        }
    }

    fn as_str_owned(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Number(n) => {
                if n.fract() == 0.0 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Self::Bool(b) => b.to_string(),
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => Some(true),
                "false" | "0" | "no" => Some(false),
                _ => None,
            },
            Self::Number(n) => Some(*n != 0.0),
        }
    }
}

fn build_rule_eval_env(inputs: &Inputs) -> BTreeMap<String, EvalVal> {
    let mut env = BTreeMap::new();

    // 1. Upstream materials (`key`, `key.resource_id`, `key.resource_kind`, `key.version`,
    //    plus unpacked JSON object fields if `resource_id` contains a JSON object payload)
    for (k, mat) in &inputs.values {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(mat.resource_id.trim()) {
            for (jk, jv) in map {
                if let Some(ev) = json_to_eval_val(&jv) {
                    env.entry(jk.clone()).or_insert_with(|| ev.clone());
                    env.entry(format!("{k}.{jk}")).or_insert(ev);
                }
            }
        }
        env.insert(k.clone(), EvalVal::Text(mat.resource_id.clone()));
        env.insert(
            format!("{k}.resource_id"),
            EvalVal::Text(mat.resource_id.clone()),
        );
        env.insert(
            format!("{k}.resource_kind"),
            EvalVal::Text(mat.resource_kind.clone()),
        );
        env.insert(format!("{k}.version"), EvalVal::Text(mat.version.clone()));
    }

    // 2. Initial scalar inputs (and unpack JSON object fields inside Text values if present)
    if let Some(ref init) = inputs.initial_values {
        for (k, v) in init {
            match v {
                InitialValue::Text(s) => {
                    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(s.trim()) {
                        for (jk, jv) in map {
                            if let Some(ev) = json_to_eval_val(&jv) {
                                env.entry(jk).or_insert(ev);
                            }
                        }
                    }
                    env.insert(k.clone(), EvalVal::Text(s.clone()));
                }
                InitialValue::Number(n) => {
                    env.insert(k.clone(), EvalVal::Number(*n));
                }
                InitialValue::Flag(b) => {
                    env.insert(k.clone(), EvalVal::Bool(*b));
                }
            }
        }
    }

    env
}

fn json_to_eval_val(val: &Value) -> Option<EvalVal> {
    match val {
        Value::Bool(b) => Some(EvalVal::Bool(*b)),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(EvalVal::Number),
        Value::String(s) => Some(EvalVal::Text(s.clone())),
        _ => None,
    }
}

fn rule_value_to_eval_val(val: &RuleValue) -> Option<EvalVal> {
    match val {
        RuleValue::Text(s) => Some(EvalVal::Text(s.clone())),
        RuleValue::Integer(i) => Some(EvalVal::Number(*i as f64)),
        RuleValue::Decimal(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(EvalVal::Number),
        RuleValue::Bool(b) => Some(EvalVal::Bool(*b)),
    }
}

fn evaluate_rule_expr(expr: &ConditionRuleExpr, env: &BTreeMap<String, EvalVal>) -> bool {
    match expr {
        ConditionRuleExpr::All { rules } => rules.iter().all(|r| evaluate_rule_expr(r, env)),
        ConditionRuleExpr::Any { rules } => rules.iter().any(|r| evaluate_rule_expr(r, env)),
        ConditionRuleExpr::Not { rule } => !evaluate_rule_expr(rule, env),
        ConditionRuleExpr::Predicate { input, op, value } => {
            let lhs = env.get(input.trim());
            match op {
                RuleOp::Exists => lhs.is_some(),
                RuleOp::NotExists => lhs.is_none(),
                _ => {
                    let Some(actual) = lhs else {
                        return false;
                    };
                    let Some(rhs) = value.as_ref().and_then(rule_value_to_eval_val) else {
                        return false;
                    };
                    match op {
                        RuleOp::Eq => values_equal(actual, &rhs),
                        RuleOp::Ne => !values_equal(actual, &rhs),
                        RuleOp::Contains => actual
                            .as_str_owned()
                            .to_ascii_lowercase()
                            .contains(&rhs.as_str_owned().to_ascii_lowercase()),
                        RuleOp::NotContains => !actual
                            .as_str_owned()
                            .to_ascii_lowercase()
                            .contains(&rhs.as_str_owned().to_ascii_lowercase()),
                        RuleOp::StartsWith => actual
                            .as_str_owned()
                            .to_ascii_lowercase()
                            .starts_with(&rhs.as_str_owned().to_ascii_lowercase()),
                        RuleOp::EndsWith => actual
                            .as_str_owned()
                            .to_ascii_lowercase()
                            .ends_with(&rhs.as_str_owned().to_ascii_lowercase()),
                        RuleOp::Gt => compare_numbers(actual, &rhs, |a, b| a > b),
                        RuleOp::Gte => compare_numbers(actual, &rhs, |a, b| a >= b),
                        RuleOp::Lt => compare_numbers(actual, &rhs, |a, b| a < b),
                        RuleOp::Lte => compare_numbers(actual, &rhs, |a, b| a <= b),
                        RuleOp::MatchesRegex => Regex::new(&rhs.as_str_owned())
                            .map(|re| re.is_match(&actual.as_str_owned()))
                            .unwrap_or(false),
                        RuleOp::Exists | RuleOp::NotExists => unreachable!(),
                    }
                }
            }
        }
    }
}

fn values_equal(a: &EvalVal, b: &EvalVal) -> bool {
    match (a, b) {
        (EvalVal::Bool(x), EvalVal::Bool(y)) => x == y,
        (EvalVal::Bool(x), other) | (other, EvalVal::Bool(x)) => other.as_bool() == Some(*x),
        (EvalVal::Number(x), EvalVal::Number(y)) => (x - y).abs() < 1e-9,
        (EvalVal::Number(x), EvalVal::Text(y)) | (EvalVal::Text(y), EvalVal::Number(x)) => {
            y.trim()
                .parse::<f64>()
                .ok()
                .is_some_and(|n| (x - n).abs() < 1e-9)
        }
        (EvalVal::Text(x), EvalVal::Text(y)) => x.trim() == y.trim(),
    }
}

fn compare_numbers(a: &EvalVal, b: &EvalVal, pred: impl FnOnce(f64, f64) -> bool) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => pred(x, y),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    And,
    Or,
    Not,
    LParen,
    RParen,
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    Ident(String),
    Str(String),
    Num(String),
    Bool(bool),
}

/// Parse a user/canvas `conditionText` into a validated restricted `ConditionRuleExpr` AST.
/// Accepts either strict JSON (`{"kind":...}`) or restricted expression syntax
/// (`needs_followup == true && score >= 80`, `summary contains "风险"`, `exists(ticket_id)`).
pub fn parse_fixed_rule_expression(raw: &str) -> AppResult<ConditionRuleExpr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation(
            "Fixed-rule condition expression cannot be empty",
        ));
    }
    if trimmed.starts_with('{') {
        let ast: ConditionRuleExpr = decode_strict_str(trimmed).map_err(|e| {
            AppError::validation(format!("Invalid JSON condition rule AST: {e}"))
        })?;
        let mut issues = Vec::new();
        crate::execution::plan::validate_rule_expr("rule", "rule", &ast, 0, &mut issues);
        if !issues.is_empty() {
            return Err(AppError::validation(format!(
                "Invalid condition rule AST: {:?}",
                issues
            )));
        }
        return Ok(ast);
    }

    let tokens = tokenize_rule_expr(trimmed)?;
    let mut parser = RuleParser {
        tokens: &tokens,
        pos: 0,
    };
    let expr = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(AppError::validation(format!(
            "Unexpected trailing token in condition rule `{trimmed}`"
        )));
    }
    let mut issues = Vec::new();
    crate::execution::plan::validate_rule_expr("rule", "rule", &expr, 0, &mut issues);
    if !issues.is_empty() {
        return Err(AppError::validation(format!(
            "Invalid condition rule `{trimmed}`: {}",
            issues
                .iter()
                .map(|i| i.code.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(expr)
}

fn tokenize_rule_expr(src: &str) -> AppResult<Vec<Tok>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            '&' if chars.get(i + 1) == Some(&'&') => {
                out.push(Tok::And);
                i += 2;
            }
            '|' if chars.get(i + 1) == Some(&'|') => {
                out.push(Tok::Or);
                i += 2;
            }
            '=' if chars.get(i + 1) == Some(&'=') => {
                out.push(Tok::Eq);
                i += 2;
            }
            '!' if chars.get(i + 1) == Some(&'=') => {
                out.push(Tok::Ne);
                i += 2;
            }
            '!' => {
                out.push(Tok::Not);
                i += 1;
            }
            '>' if chars.get(i + 1) == Some(&'=') => {
                out.push(Tok::Gte);
                i += 2;
            }
            '>' => {
                out.push(Tok::Gt);
                i += 1;
            }
            '<' if chars.get(i + 1) == Some(&'=') => {
                out.push(Tok::Lte);
                i += 2;
            }
            '<' => {
                out.push(Tok::Lt);
                i += 1;
            }
            '"' | '\'' => {
                let quote = c;
                i += 1;
                let mut buf = String::new();
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        buf.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if chars[i] == quote {
                        closed = true;
                        i += 1;
                        break;
                    }
                    buf.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    return Err(AppError::validation(
                        "Unterminated string literal in condition rule",
                    ));
                }
                out.push(Tok::Str(buf));
            }
            '-' if chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()) => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                out.push(Tok::Num(chars[start..i].iter().collect()));
            }
            d if d.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                out.push(Tok::Num(chars[start..i].iter().collect()));
            }
            ch if ch.is_ascii_alphabetic() || ch == '_' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '.' | '-'))
                {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                match word.as_str() {
                    "true" => out.push(Tok::Bool(true)),
                    "false" => out.push(Tok::Bool(false)),
                    "and" | "AND" => out.push(Tok::And),
                    "or" | "OR" => out.push(Tok::Or),
                    "not" | "NOT" => out.push(Tok::Not),
                    _ => out.push(Tok::Ident(word)),
                }
            }
            other => {
                return Err(AppError::validation(format!(
                    "Disallowed character `{other}` in restricted condition rule"
                )));
            }
        }
    }
    Ok(out)
}

struct RuleParser<'a> {
    tokens: &'a [Tok],
    pos: usize,
}

impl<'a> RuleParser<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Tok> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_or(&mut self) -> AppResult<ConditionRuleExpr> {
        let mut items = vec![self.parse_and()?];
        while self.peek() == Some(&Tok::Or) {
            self.next();
            items.push(self.parse_and()?);
        }
        if items.len() == 1 {
            Ok(items.remove(0))
        } else {
            Ok(ConditionRuleExpr::Any { rules: items })
        }
    }

    fn parse_and(&mut self) -> AppResult<ConditionRuleExpr> {
        let mut items = vec![self.parse_unary()?];
        while self.peek() == Some(&Tok::And) {
            self.next();
            items.push(self.parse_unary()?);
        }
        if items.len() == 1 {
            Ok(items.remove(0))
        } else {
            Ok(ConditionRuleExpr::All { rules: items })
        }
    }

    fn parse_unary(&mut self) -> AppResult<ConditionRuleExpr> {
        if self.peek() == Some(&Tok::Not) {
            self.next();
            let inner = self.parse_unary()?;
            return Ok(ConditionRuleExpr::Not {
                rule: Box::new(inner),
            });
        }
        if self.peek() == Some(&Tok::LParen) {
            self.next();
            let inner = self.parse_or()?;
            if self.next() != Some(&Tok::RParen) {
                return Err(AppError::validation(
                    "Missing closing `)` in condition rule expression",
                ));
            }
            return Ok(inner);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> AppResult<ConditionRuleExpr> {
        let Some(Tok::Ident(ident)) = self.next() else {
            return Err(AppError::validation(
                "Expected field identifier in condition rule expression",
            ));
        };

        // Support restricted `exists(field)` only — reject arbitrary function calls!
        if self.peek() == Some(&Tok::LParen) {
            if !ident.eq_ignore_ascii_case("exists") {
                return Err(AppError::validation(format!(
                    "Function call `{ident}(...)` is forbidden in restricted condition rules; only `exists(field)` is permitted"
                )));
            }
            self.next();
            let Some(Tok::Ident(arg)) = self.next() else {
                return Err(AppError::validation("`exists(...)` requires a field name"));
            };
            if self.next() != Some(&Tok::RParen) {
                return Err(AppError::validation("Missing `)` after `exists(field`"));
            }
            return Ok(ConditionRuleExpr::Predicate {
                input: arg.clone(),
                op: RuleOp::Exists,
                value: None,
            });
        }

        let op = match self.peek() {
            Some(Tok::Eq) => {
                self.next();
                RuleOp::Eq
            }
            Some(Tok::Ne) => {
                self.next();
                RuleOp::Ne
            }
            Some(Tok::Gt) => {
                self.next();
                RuleOp::Gt
            }
            Some(Tok::Gte) => {
                self.next();
                RuleOp::Gte
            }
            Some(Tok::Lt) => {
                self.next();
                RuleOp::Lt
            }
            Some(Tok::Lte) => {
                self.next();
                RuleOp::Lte
            }
            Some(Tok::Ident(kw))
                if matches!(
                    kw.to_ascii_lowercase().as_str(),
                    "contains" | "not_contains" | "starts_with" | "ends_with" | "matches"
                ) =>
            {
                let op_kw = kw.to_ascii_lowercase();
                self.next();
                match op_kw.as_str() {
                    "contains" => RuleOp::Contains,
                    "not_contains" => RuleOp::NotContains,
                    "starts_with" => RuleOp::StartsWith,
                    "ends_with" => RuleOp::EndsWith,
                    "matches" => RuleOp::MatchesRegex,
                    _ => unreachable!(),
                }
            }
            _ => {
                // Bare boolean identifier (e.g. `needs_followup` or `!archived`)
                return Ok(ConditionRuleExpr::Predicate {
                    input: ident.clone(),
                    op: RuleOp::Eq,
                    value: Some(RuleValue::Bool(true)),
                });
            }
        };

        let val = match self.next() {
            Some(Tok::Str(s)) => RuleValue::Text(s.clone()),
            Some(Tok::Bool(b)) => RuleValue::Bool(*b),
            Some(Tok::Num(n)) => {
                if let Ok(i) = n.parse::<i64>() {
                    RuleValue::Integer(i)
                } else {
                    RuleValue::Decimal(n.clone())
                }
            }
            _ => {
                return Err(AppError::validation(format!(
                    "Expected literal value after operator for field `{ident}`"
                )));
            }
        };

        Ok(ConditionRuleExpr::Predicate {
            input: ident.clone(),
            op,
            value: Some(val),
        })
    }
}

// ============================================================================
// Fact-First Semantic Condition Prompt & Strict JSON Parser (A261)
// ============================================================================

fn build_semantic_condition_schema(non_default_route_ids: &[String]) -> String {
    let mut route_enum: Vec<Value> = non_default_route_ids
        .iter()
        .map(|id| Value::String(id.clone()))
        .collect();
    route_enum.push(Value::String(String::new()));

    json!({
        "type": "object",
        "properties": {
            "evidence_facts": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Concrete facts quoted from the provided inputs."
            },
            "decision": {
                "type": "string",
                "enum": ["matched", "no_match", "insufficient_info"]
            },
            "route_id": {
                "type": "string",
                "enum": route_enum
            },
            "rationale": {
                "type": "string"
            }
        },
        "required": ["evidence_facts", "decision", "route_id"],
        "additionalProperties": false
    })
    .to_string()
}

fn build_semantic_condition_prompt(ctx: &NodeContext, spec: &ConditionSpec) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Condition Node: {}", ctx.node.title));
    if let Some(ref custom) = spec.evaluator_prompt {
        if !custom.trim().is_empty() {
            lines.push(format!("Guidance: {}", custom.trim()));
        }
    }
    lines.push("Candidate Routes (choose at most ONE non-default route_id):".to_string());
    for route in &spec.routes {
        if route.is_default {
            continue;
        }
        let crit = route
            .criterion
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(route.label.as_str());
        lines.push(format!(
            "- route_id=\"{}\" | label=\"{}\" | criterion: {}",
            route.route_id, route.label, crit
        ));
    }
    lines.push("Authorized Inputs:".to_string());
    lines.push(serde_json::to_string_pretty(&ctx.inputs).unwrap_or_else(|_| "{}".to_string()));
    lines.push(
        "Return JSON with `evidence_facts` first, then `decision` (`matched` | `no_match` | `insufficient_info`), `route_id` (empty if not matched), and brief `rationale`."
            .to_string(),
    );
    lines.join("\n")
}

pub fn parse_semantic_verdict_json(raw: &str, turn_id: Option<String>) -> SemanticRouteVerdict {
    let trimmed = raw.trim();
    let json_slice = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(s), Some(e)) if e >= s => &trimmed[s..=e],
        _ => trimmed,
    };
    let Ok(val) = serde_json::from_str::<Value>(json_slice) else {
        return SemanticRouteVerdict::InsufficientInfo {
            missing_detail: "Semantic evaluator returned non-JSON output".to_string(),
            turn_id,
        };
    };
    let decision = val
        .get("decision")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let route_id = val
        .get("route_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let rationale = val
        .get("rationale")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    match decision.as_str() {
        "matched" if !route_id.is_empty() => SemanticRouteVerdict::Selected {
            route_id,
            rationale,
            turn_id,
        },
        "no_match" => SemanticRouteVerdict::NoMatch { rationale, turn_id },
        "insufficient_info" => SemanticRouteVerdict::InsufficientInfo {
            missing_detail: rationale
                .unwrap_or_else(|| "Inputs lack sufficient information for routing".to_string()),
            turn_id,
        },
        _ => SemanticRouteVerdict::InsufficientInfo {
            missing_detail: format!("Unrecognized semantic routing decision `{decision}`"),
            turn_id,
        },
    }
}
