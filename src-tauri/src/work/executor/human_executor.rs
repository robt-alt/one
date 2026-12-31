use futures_util::future::BoxFuture;
use std::sync::Arc;

use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{NodeSpec, Observed, Purpose, WaitScope, V1};
use crate::shared::error::{AppError, AppResult};

/// Business-agnostic `NodeExecutor` for `NodeKind::Human` confirmation / acceptance gates (3.2).
/// Immediately emits an explicit `WaitScope::Approval` without holding any Agent session or quota.
pub struct HumanNodeExecutor;

impl NodeExecutor for HumanNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Human
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Human(spec) = &ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_human_spec"));
            };
            let actor_ids = if spec.assignee.trim().is_empty() || spec.assignee == "*" {
                Vec::new()
            } else {
                vec![spec.assignee.clone()]
            };
            let actions = if spec.actions.is_empty() {
                vec!["approve".to_string(), "reject".to_string()]
            } else {
                spec.actions.clone()
            };
            let material_set_id = Some(format!(
                "ms:{}:{}:g{}",
                ctx.key.run_id, ctx.node.node_id, ctx.key.generation
            ));
            Ok(NodeOutcome::Waiting(WaitScope::Approval {
                v: V1,
                purpose: match spec.purpose {
                    Purpose::Decision => Purpose::Decision,
                    Purpose::Acceptance => Purpose::Acceptance,
                },
                actor_ids,
                actions,
                node_ids: vec![ctx.node.node_id.clone()],
                materials: ctx.inputs.values.clone(),
                round_id: None,
                material_set_id,
            }))
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            // Human gates stay safely waiting across Core restarts until explicitly answered.
            Ok(NodeObservation {
                state: Observed::InFlight,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}
