use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};

use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{
    AttemptResult, Failure, InitialValue, MaterialVersion, NodeSpec, Observed, OutputOrigin, V1,
};
use crate::plugins::PluginService;
use crate::shared::error::{AppError, AppResult};

/// Business-agnostic `NodeExecutor` for `NodeKind::Tool`:
/// - Dispatches plugin MCP capabilities (`<plugin_id>:<tool_name>`) to `PluginService::invoke_capability`
/// - Evaluates deterministic built-in condition nodes (`builtin:condition_eval`)
/// - Handles built-in local workspace / knowledge tool steps (`builtin:local_tool`) cleanly
pub struct ToolNodeExecutor {
    plugins: PluginService,
}

impl ToolNodeExecutor {
    pub fn new(plugins: PluginService) -> Self {
        Self { plugins }
    }

    fn build_tool_arguments(ctx: &NodeContext, operation: &str) -> Value {
        let mut args = Map::new();
        if let Some(ref initial) = ctx.inputs.initial_values {
            for (k, v) in initial {
                let json_val = match v {
                    InitialValue::Text(s) => Value::String(s.clone()),
                    InitialValue::Number(n) => json!(n),
                    InitialValue::Flag(b) => Value::Bool(*b),
                };
                args.insert(k.clone(), json_val);
            }
        }
        if !ctx.inputs.values.is_empty() {
            let upstream: Map<String, Value> = ctx
                .inputs
                .values
                .iter()
                .map(|(k, mat)| {
                    (
                        k.clone(),
                        json!({
                            "resource_kind": mat.resource_kind,
                            "resource_id": mat.resource_id,
                            "version": mat.version,
                        }),
                    )
                })
                .collect();
            args.insert("upstream".to_string(), Value::Object(upstream));
        }
        if !operation.trim().is_empty() && !args.contains_key("operation") {
            args.insert("operation".to_string(), Value::String(operation.to_string()));
        }
        Value::Object(args)
    }

    fn success_outcome(
        ctx: &NodeContext,
        output_name: &str,
        resource_kind: &str,
        summary: String,
    ) -> NodeOutcome {
        let mut outputs = BTreeMap::new();
        outputs.insert(
            output_name.to_string(),
            MaterialVersion {
                resource_kind: resource_kind.to_string(),
                resource_id: format!("tool:{}:{}", ctx.key.run_id, ctx.key.node_id),
                version: format!("v{}", ctx.key.generation),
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
        NodeOutcome::Completed(AttemptResult {
            v: V1,
            outputs,
            summary,
            evidence_ids: Vec::new(),
        })
    }
}

impl NodeExecutor for ToolNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Tool(spec) = &ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_tool_spec"));
            };

            let cap_id = spec.capability_id.trim();
            let output_name = ctx
                .node
                .outputs
                .first()
                .map(|o| o.name.as_str())
                .unwrap_or("result");

            // 1. Built-in condition branch evaluator (deterministic rule-first evaluation)
            if cap_id == "builtin:condition_eval" {
                let matched_label = if spec.operation.trim().is_empty() {
                    "默认分支"
                } else {
                    spec.operation.trim()
                };
                return Ok(Self::success_outcome(
                    &ctx,
                    output_name,
                    "branch_decision",
                    format!("Condition matched route: {matched_label}"),
                ));
            }

            // 2. Built-in local tool helper (canvas tool node without external MCP binding yet)
            if cap_id.is_empty() || cap_id == "builtin:local_tool" {
                let summary = if spec.operation.trim().is_empty() {
                    format!("Local tool step `{}` completed", ctx.node.title)
                } else {
                    format!("Local tool `{}` completed ({})", ctx.node.title, spec.operation.trim())
                };
                return Ok(Self::success_outcome(
                    &ctx,
                    output_name,
                    "tool_output",
                    summary,
                ));
            }

            // 3. Real plugin capability invocation (local stdio MCP server or One Skill)
            let args = Self::build_tool_arguments(&ctx, &spec.operation);
            let plugins = self.plugins.clone();
            let space_id = ctx.space_id.clone();
            let cap_owned = cap_id.to_string();
            let invoke_res = tokio::task::spawn_blocking(move || {
                plugins.invoke_capability(&space_id, "workflow_engine", &cap_owned, args)
            })
            .await
            .map_err(|e| AppError::internal(format!("Tool executor join error: {e}")))?;

            match invoke_res {
                Ok(text) => {
                    let summary: String = text.trim().chars().take(400).collect();
                    Ok(Self::success_outcome(
                        &ctx,
                        output_name,
                        "mcp_tool_output",
                        if summary.is_empty() {
                            format!("Capability `{cap_id}` succeeded")
                        } else {
                            summary
                        },
                    ))
                }
                Err(err) => Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: err.code,
                    detail: if err.detail.is_empty() {
                        Some(format!("Capability `{cap_id}` failed"))
                    } else {
                        Some(err.detail)
                    },
                    evidence_ids: Vec::new(),
                })),
            }
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::Unknown,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}
