use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::execution::ports::{NodeKind, PlanIssue};
use crate::execution::wire::{
    Assignment, ExecutionNode, ExecutionPlan, InputRef, Materials, NodeSpec, Requirement, V1,
};

/// Capabilities declared by the host runtime when validating a candidate plan.
#[derive(Debug, Clone, Default)]
pub struct Capabilities {
    pub registered_kinds: BTreeSet<NodeKind>,
    pub allow_unregistered_kinds: bool,
    pub initial_input_keys: Option<BTreeSet<String>>,
}

impl Capabilities {
    pub fn all_v1() -> Self {
        let mut set = BTreeSet::new();
        set.insert(NodeKind::Agent);
        set.insert(NodeKind::Tool);
        set.insert(NodeKind::Human);
        set.insert(NodeKind::Task);
        set.insert(NodeKind::Workflow);
        Self {
            registered_kinds: set,
            allow_unregistered_kinds: true,
            initial_input_keys: None,
        }
    }
}

/// Validated in-memory DAG representation of an `ExecutionPlan`.
#[derive(Debug, Clone)]
pub struct Graph {
    pub nodes: BTreeMap<String, ExecutionNode>,
    pub upstream: BTreeMap<String, BTreeSet<String>>,
    pub downstream: BTreeMap<String, BTreeSet<String>>,
    pub topo_order: Vec<String>,
    pub required_outputs: BTreeMap<String, InputRef>,
}

/// Node runtime fact snapshot used by pure eligibility evaluation (`before_node` / `evaluate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeFactStatus {
    Unready,
    Ready,
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
    Skipped,
}

#[derive(Debug, Clone, Default)]
pub struct NodeFact {
    pub status: Option<NodeFactStatus>,
    pub available_outputs: BTreeSet<String>,
    pub approved_materials: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RunFacts {
    pub initial_inputs: BTreeSet<String>,
    pub nodes: BTreeMap<String, NodeFact>,
    pub registered_executors: BTreeSet<NodeKind>,
    pub allowed_nodes: Option<BTreeSet<String>>,
}

/// Result of pure eligibility calculation for one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    Ready,
    Waiting { missing: Vec<String> },
    BlockedByFailure { root_node_id: String },
    MissingExecutor { kind: NodeKind },
    OutOfScope,
}

/// Incremental patch against a specific `base_version` of an `ExecutionPlan` (D88 / N-P2-03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanPatch {
    pub base_version: i64,
    pub edits: Vec<PlanEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanEdit {
    Add {
        node: ExecutionNode,
    },
    Replace {
        node_id: String,
        node: ExecutionNode,
    },
    Remove {
        node_id: String,
    },
    SetRequiredOutputs {
        outputs: BTreeMap<String, InputRef>,
    },
}

/// Pure result of applying a `PlanPatch` to an existing `ExecutionPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchOutcome {
    pub candidate: ExecutionPlan,
    /// Nodes directly modified or added by the patch.
    pub changed_nodes: BTreeSet<String>,
    /// Nodes whose effective requirements or transitive upstream inputs changed (must invalidate).
    pub invalidated_nodes: BTreeSet<String>,
    /// Unchanged nodes whose prior completed attempts may be safely retained.
    pub reusable_nodes: BTreeSet<String>,
    /// True when the patch produced zero semantic difference vs the base plan.
    pub is_noop: bool,
}

/// Validate an `ExecutionPlan` (format v1) into a cycle-free, topologically sorted `Graph`.
pub fn validate(plan: &ExecutionPlan, caps: &Capabilities) -> Result<Graph, Vec<PlanIssue>> {
    let mut issues = Vec::new();
    let mut nodes: BTreeMap<String, ExecutionNode> = BTreeMap::new();
    let mut outputs_by_node: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    if plan.nodes.is_empty() {
        issues.push(PlanIssue {
            node_id: None,
            code: "plan.empty_nodes".to_string(),
            path: "nodes".to_string(),
            related_ids: Vec::new(),
        });
    }

    for (idx, node) in plan.nodes.iter().enumerate() {
        if node.node_id.trim().is_empty() {
            issues.push(PlanIssue {
                node_id: None,
                code: "plan.empty_node_id".to_string(),
                path: format!("nodes[{idx}].node_id"),
                related_ids: Vec::new(),
            });
            continue;
        }
        if nodes.contains_key(&node.node_id) {
            issues.push(PlanIssue {
                node_id: Some(node.node_id.clone()),
                code: "plan.duplicate_node_id".to_string(),
                path: format!("nodes[{idx}].node_id"),
                related_ids: vec![node.node_id.clone()],
            });
            continue;
        }

        // Validate output uniqueness and non-empty names
        let mut out_set = BTreeSet::new();
        for (o_idx, out) in node.outputs.iter().enumerate() {
            if out.name.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.empty_output_name".to_string(),
                    path: format!("nodes[{idx}].outputs[{o_idx}].name"),
                    related_ids: Vec::new(),
                });
            } else if !out_set.insert(out.name.clone()) {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.duplicate_output_name".to_string(),
                    path: format!("nodes[{idx}].outputs[{o_idx}].name"),
                    related_ids: vec![out.name.clone()],
                });
            }
        }
        outputs_by_node.insert(node.node_id.clone(), out_set);

        // Spec-specific structural checks
        validate_node_spec(node, idx, caps, &mut issues);

        nodes.insert(node.node_id.clone(), node.clone());
    }

    let mut upstream: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut downstream: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for id in nodes.keys() {
        upstream.insert(id.clone(), BTreeSet::new());
        downstream.insert(id.clone(), BTreeSet::new());
    }

    // Validate edges from prerequisites + inputs
    for node in nodes.values() {
        for (p_idx, req) in node.prerequisites.iter().enumerate() {
            let target_id = match req {
                Requirement::Succeeded { node_id }
                | Requirement::Ended { node_id }
                | Requirement::Approved { node_id, .. } => node_id,
            };
            if target_id == &node.node_id {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.self_dependency".to_string(),
                    path: format!("nodes[{}].prerequisites[{p_idx}]", node.node_id),
                    related_ids: vec![target_id.clone()],
                });
            } else if !nodes.contains_key(target_id) {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.missing_prerequisite".to_string(),
                    path: format!("nodes[{}].prerequisites[{p_idx}]", node.node_id),
                    related_ids: vec![target_id.clone()],
                });
            } else {
                upstream.get_mut(&node.node_id).unwrap().insert(target_id.clone());
                downstream.get_mut(target_id).unwrap().insert(node.node_id.clone());
            }
        }

        for (in_key, input_ref) in &node.inputs {
            validate_input_ref(
                Some(&node.node_id),
                &format!("nodes[{}].inputs.{in_key}", node.node_id),
                input_ref,
                &nodes,
                &outputs_by_node,
                caps,
                &mut issues,
            );
            if let InputRef::Upstream { node_id: src, .. } = input_ref {
                if src != &node.node_id && nodes.contains_key(src) {
                    upstream.get_mut(&node.node_id).unwrap().insert(src.clone());
                    downstream.get_mut(src).unwrap().insert(node.node_id.clone());
                }
            }
        }
    }

    // Validate required_outputs references
    for (out_key, input_ref) in &plan.required_outputs {
        validate_input_ref(
            None,
            &format!("required_outputs.{out_key}"),
            input_ref,
            &nodes,
            &outputs_by_node,
            caps,
            &mut issues,
        );
    }

    // Deterministic Kahn topological sort (BTreeMap keys guarantee lexicographical tie-break)
    let mut in_degree: BTreeMap<String, usize> = upstream
        .iter()
        .map(|(id, deps)| (id.clone(), deps.len()))
        .collect();
    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter_map(|(id, &deg)| (deg == 0).then(|| id.clone()))
        .collect();
    let mut topo_order = Vec::with_capacity(nodes.len());

    while let Some(curr) = queue.pop_front() {
        topo_order.push(curr.clone());
        if let Some(children) = downstream.get(&curr) {
            for child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(child.clone());
                    }
                }
            }
        }
    }

    if topo_order.len() != nodes.len() {
        let cycle_nodes: Vec<String> = in_degree
            .into_iter()
            .filter_map(|(id, deg)| (deg > 0).then_some(id))
            .collect();
        issues.push(PlanIssue {
            node_id: cycle_nodes.first().cloned(),
            code: "plan.cycle_detected".to_string(),
            path: "nodes".to_string(),
            related_ids: cycle_nodes,
        });
    }

    if !issues.is_empty() {
        return Err(issues);
    }

    Ok(Graph {
        nodes,
        upstream,
        downstream,
        topo_order,
        required_outputs: plan.required_outputs.clone(),
    })
}

fn validate_node_spec(
    node: &ExecutionNode,
    idx: usize,
    caps: &Capabilities,
    issues: &mut Vec<PlanIssue>,
) {
    let kind = NodeKind::from_spec(&node.spec);
    if !caps.allow_unregistered_kinds && !caps.registered_kinds.contains(&kind) {
        issues.push(PlanIssue {
            node_id: Some(node.node_id.clone()),
            code: "plan.unregistered_executor".to_string(),
            path: format!("nodes[{idx}].spec"),
            related_ids: vec![kind.as_str().to_string()],
        });
    }
    match &node.spec {
        NodeSpec::Agent(spec) => {
            if spec.brief.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.agent_brief_empty".to_string(),
                    path: format!("nodes[{idx}].spec.brief"),
                    related_ids: Vec::new(),
                });
            }
            match &spec.assignment {
                Assignment::Existing { agent_id } if agent_id.trim().is_empty() => {
                    issues.push(PlanIssue {
                        node_id: Some(node.node_id.clone()),
                        code: "plan.agent_id_empty".to_string(),
                        path: format!("nodes[{idx}].spec.assignment.agent_id"),
                        related_ids: Vec::new(),
                    });
                }
                Assignment::Dynamic { role_key, name, .. }
                    if role_key.trim().is_empty() || name.trim().is_empty() =>
                {
                    issues.push(PlanIssue {
                        node_id: Some(node.node_id.clone()),
                        code: "plan.dynamic_assignment_incomplete".to_string(),
                        path: format!("nodes[{idx}].spec.assignment"),
                        related_ids: Vec::new(),
                    });
                }
                _ => {}
            }
        }
        NodeSpec::Human(spec) => {
            if spec.actions.is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.human_actions_empty".to_string(),
                    path: format!("nodes[{idx}].spec.actions"),
                    related_ids: Vec::new(),
                });
            }
        }
        NodeSpec::Task(spec) => {
            if spec.assignment_key.trim().is_empty() || spec.deliverable.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.task_spec_incomplete".to_string(),
                    path: format!("nodes[{idx}].spec"),
                    related_ids: Vec::new(),
                });
            }
        }
        NodeSpec::Tool(spec) => {
            if spec.capability_id.trim().is_empty() || spec.operation.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.tool_spec_incomplete".to_string(),
                    path: format!("nodes[{idx}].spec"),
                    related_ids: Vec::new(),
                });
            }
        }
        NodeSpec::Workflow(spec) => {
            if spec.workflow_id.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.workflow_id_empty".to_string(),
                    path: format!("nodes[{idx}].spec.workflow_id"),
                    related_ids: Vec::new(),
                });
            }
        }
    }
}

fn validate_input_ref(
    owner_node: Option<&str>,
    path: &str,
    input_ref: &InputRef,
    nodes: &BTreeMap<String, ExecutionNode>,
    outputs_by_node: &BTreeMap<String, BTreeSet<String>>,
    caps: &Capabilities,
    issues: &mut Vec<PlanIssue>,
) {
    match input_ref {
        InputRef::Initial { input_key } => {
            if input_key.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.empty_input_key".to_string(),
                    path: path.to_string(),
                    related_ids: Vec::new(),
                });
            } else if let Some(keys) = &caps.initial_input_keys {
                if !keys.contains(input_key) {
                    issues.push(PlanIssue {
                        node_id: owner_node.map(str::to_string),
                        code: "plan.missing_initial_input".to_string(),
                        path: path.to_string(),
                        related_ids: vec![input_key.clone()],
                    });
                }
            }
        }
        InputRef::Upstream { node_id, output } => {
            if owner_node == Some(node_id.as_str()) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.self_dependency".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else if !nodes.contains_key(node_id) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.missing_upstream_node".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else if !outputs_by_node
                .get(node_id)
                .map(|set| set.contains(output))
                .unwrap_or(false)
            {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.missing_upstream_output".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone(), output.clone()],
                });
            }
        }
    }
}

/// Evaluate whether a single node is eligible to be claimed given current `RunFacts`.
pub fn before_node(node: &ExecutionNode, facts: &RunFacts) -> Eligibility {
    if let Some(allowed) = &facts.allowed_nodes {
        if !allowed.contains(&node.node_id) {
            return Eligibility::OutOfScope;
        }
    }
    let kind = NodeKind::from_spec(&node.spec);
    if !facts.registered_executors.is_empty() && !facts.registered_executors.contains(&kind) {
        return Eligibility::MissingExecutor { kind };
    }

    let mut missing = Vec::new();
    for req in &node.prerequisites {
        match req {
            Requirement::Succeeded { node_id } => match facts.nodes.get(node_id).and_then(|f| f.status) {
                Some(NodeFactStatus::Completed) => {}
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    return Eligibility::BlockedByFailure {
                        root_node_id: node_id.clone(),
                    };
                }
                _ => missing.push(format!("succeeded:{node_id}")),
            },
            Requirement::Ended { node_id } => match facts.nodes.get(node_id).and_then(|f| f.status) {
                Some(
                    NodeFactStatus::Completed
                    | NodeFactStatus::Failed
                    | NodeFactStatus::Cancelled
                    | NodeFactStatus::Skipped,
                ) => {}
                _ => missing.push(format!("ended:{node_id}")),
            },
            Requirement::Approved {
                node_id,
                material_scope,
            } => {
                let fact = facts.nodes.get(node_id);
                match fact.and_then(|f| f.status) {
                    Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                        return Eligibility::BlockedByFailure {
                            root_node_id: node_id.clone(),
                        };
                    }
                    Some(NodeFactStatus::Completed) => {
                        let approved = &fact.unwrap().approved_materials;
                        for mat in material_scope {
                            if !approved.contains(mat) {
                                missing.push(format!("approved:{node_id}:{mat}"));
                            }
                        }
                    }
                    _ => missing.push(format!("approved:{node_id}")),
                }
            }
        }
    }

    for (in_key, input_ref) in &node.inputs {
        match input_ref {
            InputRef::Initial { input_key } => {
                if !facts.initial_inputs.contains(input_key) {
                    missing.push(format!("initial:{input_key}"));
                }
            }
            InputRef::Upstream { node_id, output } => {
                let fact = facts.nodes.get(node_id);
                match fact.and_then(|f| f.status) {
                    Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                        return Eligibility::BlockedByFailure {
                            root_node_id: node_id.clone(),
                        };
                    }
                    Some(NodeFactStatus::Completed) => {
                        if !fact.unwrap().available_outputs.contains(output) {
                            missing.push(format!("input:{in_key}:{node_id}.{output}"));
                        }
                    }
                    _ => missing.push(format!("input:{in_key}:{node_id}.{output}")),
                }
            }
        }
    }

    if missing.is_empty() {
        Eligibility::Ready
    } else {
        Eligibility::Waiting { missing }
    }
}

/// Evaluate eligibility across all nodes in `graph` in deterministic topological order.
pub fn evaluate(graph: &Graph, facts: &RunFacts) -> BTreeMap<String, Eligibility> {
    let mut out = BTreeMap::new();
    for node_id in &graph.topo_order {
        if let Some(node) = graph.nodes.get(node_id) {
            out.insert(node_id.clone(), before_node(node, facts));
        }
    }
    out
}

/// Apply an incremental `PlanPatch` to `current_plan`, enforce stable node ID / retired ID rules,
/// validate the resulting DAG, and compute exact `changed_nodes`, transitive `invalidated_nodes`,
/// and `reusable_nodes` (preserving unaffected completed outputs per N-P2-03).
pub fn apply_patch(
    current_plan: &ExecutionPlan,
    current_version: i64,
    retired_node_ids: &BTreeSet<String>,
    patch: &PlanPatch,
    caps: &Capabilities,
    _effective_inputs: Option<&BTreeMap<String, Materials>>,
) -> Result<PatchOutcome, Vec<PlanIssue>> {
    if patch.base_version != current_version {
        return Err(vec![PlanIssue {
            node_id: None,
            code: "work.plan_conflict".to_string(),
            path: "base_version".to_string(),
            related_ids: vec![current_version.to_string(), patch.base_version.to_string()],
        }]);
    }

    let mut issues = Vec::new();
    let mut node_map: BTreeMap<String, ExecutionNode> = current_plan
        .nodes
        .iter()
        .map(|n| (n.node_id.clone(), n.clone()))
        .collect();
    let mut required_outputs = current_plan.required_outputs.clone();

    let mut touched_ids = BTreeSet::new();
    let mut directly_changed = BTreeSet::new();
    let mut removed_ids = BTreeSet::new();

    for (idx, edit) in patch.edits.iter().enumerate() {
        match edit {
            PlanEdit::Add { node } => {
                if !touched_ids.insert(node.node_id.clone()) {
                    issues.push(PlanIssue {
                        node_id: Some(node.node_id.clone()),
                        code: "patch.duplicate_target".to_string(),
                        path: format!("edits[{idx}]"),
                        related_ids: vec![node.node_id.clone()],
                    });
                    continue;
                }
                if node_map.contains_key(&node.node_id) || retired_node_ids.contains(&node.node_id) {
                    issues.push(PlanIssue {
                        node_id: Some(node.node_id.clone()),
                        code: "patch.id_already_used_or_retired".to_string(),
                        path: format!("edits[{idx}].node.node_id"),
                        related_ids: vec![node.node_id.clone()],
                    });
                    continue;
                }
                node_map.insert(node.node_id.clone(), node.clone());
                directly_changed.insert(node.node_id.clone());
            }
            PlanEdit::Replace { node_id, node } => {
                if node.node_id != *node_id {
                    issues.push(PlanIssue {
                        node_id: Some(node_id.clone()),
                        code: "patch.replace_id_mismatch".to_string(),
                        path: format!("edits[{idx}]"),
                        related_ids: vec![node_id.clone(), node.node_id.clone()],
                    });
                    continue;
                }
                if !touched_ids.insert(node_id.clone()) {
                    issues.push(PlanIssue {
                        node_id: Some(node_id.clone()),
                        code: "patch.duplicate_target".to_string(),
                        path: format!("edits[{idx}]"),
                        related_ids: vec![node_id.clone()],
                    });
                    continue;
                }
                let Some(prev) = node_map.get(node_id) else {
                    issues.push(PlanIssue {
                        node_id: Some(node_id.clone()),
                        code: "patch.unknown_node".to_string(),
                        path: format!("edits[{idx}].node_id"),
                        related_ids: vec![node_id.clone()],
                    });
                    continue;
                };
                let semantic_changed = !nodes_semantically_equivalent(prev, node);
                node_map.insert(node_id.clone(), node.clone());
                if semantic_changed {
                    directly_changed.insert(node_id.clone());
                }
            }
            PlanEdit::Remove { node_id } => {
                if !touched_ids.insert(node_id.clone()) {
                    issues.push(PlanIssue {
                        node_id: Some(node_id.clone()),
                        code: "patch.duplicate_target".to_string(),
                        path: format!("edits[{idx}]"),
                        related_ids: vec![node_id.clone()],
                    });
                    continue;
                }
                if node_map.remove(node_id).is_none() {
                    issues.push(PlanIssue {
                        node_id: Some(node_id.clone()),
                        code: "patch.unknown_node".to_string(),
                        path: format!("edits[{idx}].node_id"),
                        related_ids: vec![node_id.clone()],
                    });
                    continue;
                }
                removed_ids.insert(node_id.clone());
            }
            PlanEdit::SetRequiredOutputs { outputs } => {
                required_outputs = outputs.clone();
            }
        }
    }

    if !issues.is_empty() {
        return Err(issues);
    }

    let candidate = ExecutionPlan {
        format_version: V1,
        nodes: node_map.into_values().collect(),
        required_outputs: required_outputs.clone(),
    };

    // Validate the resulting full graph (catches dangling refs, removed required outputs, cycles)
    let graph = validate(&candidate, caps)?;

    // Propagate invalidation transitively along downstream edges of directly changed nodes
    let mut invalidated = BTreeSet::new();
    let mut q: VecDeque<String> = directly_changed.iter().cloned().collect();
    while let Some(id) = q.pop_front() {
        if !invalidated.insert(id.clone()) {
            continue;
        }
        if let Some(children) = graph.downstream.get(&id) {
            for child in children {
                if !invalidated.contains(child) {
                    q.push_back(child.clone());
                }
            }
        }
    }

    let prev_ids: BTreeSet<String> = current_plan.nodes.iter().map(|n| n.node_id.clone()).collect();
    let reusable_nodes: BTreeSet<String> = graph
        .nodes
        .keys()
        .filter(|id| prev_ids.contains(*id) && !invalidated.contains(*id))
        .cloned()
        .collect();

    let is_noop = directly_changed.is_empty()
        && removed_ids.is_empty()
        && required_outputs == current_plan.required_outputs;

    Ok(PatchOutcome {
        candidate,
        changed_nodes: directly_changed,
        invalidated_nodes: invalidated,
        reusable_nodes,
        is_noop,
    })
}

/// Compare two `ExecutionNode`s for execution semantics (ignoring display `title` only, per N-P2-03).
pub fn nodes_semantically_equivalent(a: &ExecutionNode, b: &ExecutionNode) -> bool {
    a.node_id == b.node_id
        && a.prerequisites == b.prerequisites
        && a.inputs == b.inputs
        && a.outputs == b.outputs
        && a.spec == b.spec
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
