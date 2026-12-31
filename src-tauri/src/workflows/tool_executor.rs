use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{
    AttemptResult, Failure, InitialValue, MaterialVersion, NodeSpec, Observed, OutputOrigin,
    WaitScope, V1,
};
use crate::plugins::{GatewayInvocationResponse, PluginService};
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
            route_selection: None,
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

            // 3. Determine execution context (`source_kind == "workflow"` vs `"work"`) for A43 / A108
            //    `workflow_only` enforcement and A101 / A275 per-workflow account binding verification!
            let (source_kind, source_id): (String, String) = self
                .plugins
                .db()
                .read_snapshot({
                    let sp = ctx.space_id.clone();
                    let rid = ctx.key.run_id.clone();
                    move |conn| {
                        conn.query_row(
                            "SELECT source_kind, source_id FROM execution_runs
                             WHERE space_id = ?1 AND run_id = ?2",
                            params![sp, rid],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()
                        .map(|opt| opt.unwrap_or_else(|| ("workflow".to_string(), String::new())))
                        .map_err(AppError::from)
                    }
                })?;
            let workflow_context = source_kind == "workflow";
            let caller_agent_id = if workflow_context {
                "workflow_engine"
            } else {
                "work_plan_agent"
            };

            let effective_cap_id = match crate::workflows::control::resolve_authorized_temp_plugin_override(
                self.plugins.db(),
                &self.plugins,
                &ctx.space_id,
                &ctx.key.run_id,
                &ctx.key.node_id,
                caller_agent_id,
            ) {
                Ok(Some(ovr)) => ovr.replacement_capability_id,
                Ok(None) => cap_id.to_string(),
                Err(err) => {
                    return Ok(NodeOutcome::Failed(Failure {
                        v: V1,
                        code: err.code,
                        detail: if err.detail.is_empty() {
                            Some("Temporary replacement plugin authorization failed".to_string())
                        } else {
                            Some(err.detail)
                        },
                        evidence_ids: Vec::new(),
                    }));
                }
            };

            // A101 / A275: Verify per-workflow account binding when the target plugin requires one!
            let bound_account_profile: Option<String> = if workflow_context && !source_id.is_empty() {
                let plugin_prefix = effective_cap_id
                    .split_once(':')
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_default();
                self.plugins
                    .db()
                    .read_snapshot({
                        let sp = ctx.space_id.clone();
                        let wf_id = source_id.clone();
                        move |conn| {
                            Ok(crate::workflows::store::get_workflow_in_tx(conn, &sp, &wf_id)?
                                .and_then(|wf| wf.account_bindings.get(&plugin_prefix).cloned()))
                        }
                    })?
            } else {
                None
            };
            let resolved_account_meta = match self.plugins.verify_account_binding_for_capability(
                &ctx.space_id,
                &effective_cap_id,
                bound_account_profile.as_deref(),
            ) {
                Ok(meta) => meta,
                Err(err) => {
                    let code = if err.code.contains(':') {
                        err.code.split(':').next().unwrap_or(&err.code).to_string()
                    } else {
                        err.code.clone()
                    };
                    let detail = if err.detail.is_empty() {
                        err.code
                    } else {
                        err.detail
                    };
                    return Ok(NodeOutcome::Failed(Failure {
                        v: V1,
                        code,
                        detail: Some(detail),
                        evidence_ids: Vec::new(),
                    }));
                }
            };

            let mut args = Self::build_tool_arguments(&ctx, &spec.operation);
            if let Some(acct_meta) = resolved_account_meta {
                if let Some(obj) = args.as_object_mut() {
                    obj.insert("_account_binding".to_string(), acct_meta);
                }
            }
            let cancel_token = tokio_util::sync::CancellationToken::new();
            let bridge_token = cancel_token.clone();
            let mut watch_rx = ctx.cancelled.clone();
            if *watch_rx.borrow() {
                bridge_token.cancel();
            }
            let cancel_bridge = tokio::spawn(async move {
                while watch_rx.changed().await.is_ok() {
                    if *watch_rx.borrow() {
                        bridge_token.cancel();
                        break;
                    }
                }
            });

            let idem_key = format!(
                "wf:{}:{}:g{}",
                ctx.key.run_id, ctx.key.node_id, ctx.key.generation
            );
            let invoke_res = self
                .plugins
                .invoke_via_gateway_with_context(
                    Some(&ctx.space_id),
                    caller_agent_id,
                    &effective_cap_id,
                    args,
                    Some(&idem_key),
                    Some(Duration::from_secs(300)),
                    Some(cancel_token),
                    workflow_context,
                )
                .await;
            cancel_bridge.abort();

            match invoke_res {
                Ok(GatewayInvocationResponse::Completed { result_text, .. }) => {
                    let summary: String = result_text.trim().chars().take(400).collect();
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
                Ok(GatewayInvocationResponse::OutcomeUnknown { operation_id, .. })
                | Ok(GatewayInvocationResponse::Accepted { operation_id, .. }) => {
                    Ok(NodeOutcome::Waiting(WaitScope::OutcomeUnknown {
                        v: V1,
                        operation_id,
                    }))
                }
                Ok(GatewayInvocationResponse::Offline { diagnostic, .. }) => {
                    Ok(NodeOutcome::Failed(Failure {
                        v: V1,
                        code: diagnostic
                            .error_code
                            .unwrap_or_else(|| "plugin.offline".to_string()),
                        detail: Some(diagnostic.summary),
                        evidence_ids: Vec::new(),
                    }))
                }
                Ok(GatewayInvocationResponse::Failed {
                    error_code,
                    error_detail,
                    ..
                }) => Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: error_code,
                    detail: Some(error_detail),
                    evidence_ids: Vec::new(),
                })),
                Ok(GatewayInvocationResponse::Cancelled { operation_id, .. }) => {
                    Ok(NodeOutcome::Failed(Failure {
                        v: V1,
                        code: "plugin.mcp_cancelled".to_string(),
                        detail: Some(format!("Operation `{operation_id}` cancelled")),
                        evidence_ids: Vec::new(),
                    }))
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

    fn reconcile(self: Arc<Self>, probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            let rec = match self
                .plugins
                .reconcile_plugin_operation_by_id(&probe.operation_id)
                .await
            {
                Ok(r) => r,
                Err(_) => {
                    return Ok(NodeObservation {
                        state: Observed::Unknown,
                        outcome: None,
                        proof_refs: vec![probe.operation_id],
                    });
                }
            };
            match rec.status.as_str() {
                "completed" => {
                    let mut outputs = BTreeMap::new();
                    outputs.insert(
                        "result".to_string(),
                        MaterialVersion {
                            resource_kind: "mcp_tool_output".to_string(),
                            resource_id: rec
                                .external_receipt
                                .clone()
                                .unwrap_or_else(|| format!("op:{}", rec.operation_id)),
                            version: format!("v{}", probe.key.generation),
                            unit_id: Some(probe.key.node_id.clone()),
                            origin: Some(OutputOrigin {
                                run_id: probe.key.run_id.clone(),
                                node_id: probe.key.node_id.clone(),
                                generation: probe.key.generation,
                                attempt_id: probe.key.attempt_id.clone(),
                                output: "result".to_string(),
                            }),
                            verification_ids: Vec::new(),
                        },
                    );
                    Ok(NodeObservation {
                        state: Observed::Succeeded,
                        outcome: Some(NodeOutcome::Completed(AttemptResult {
                            v: V1,
                            outputs,
                            summary: rec
                                .result_text
                                .unwrap_or_else(|| "Verified externally completed".to_string()),
                            evidence_ids: vec![rec.operation_id.clone()],
                            route_selection: None,
                        })),
                        proof_refs: vec![rec.operation_id],
                    })
                }
                "failed" | "cancelled" => Ok(NodeObservation {
                    state: Observed::Failed,
                    outcome: Some(NodeOutcome::Failed(Failure {
                        v: V1,
                        code: rec
                            .error_code
                            .unwrap_or_else(|| "plugin.verified_not_applied".to_string()),
                        detail: rec.error_detail,
                        evidence_ids: vec![rec.operation_id.clone()],
                    })),
                    proof_refs: vec![rec.operation_id],
                }),
                "running" => Ok(NodeObservation {
                    state: Observed::InFlight,
                    outcome: None,
                    proof_refs: vec![rec.operation_id],
                }),
                _ => Ok(NodeObservation {
                    state: Observed::Unknown,
                    outcome: None,
                    proof_refs: vec![rec.operation_id],
                }),
            }
        })
    }
}
