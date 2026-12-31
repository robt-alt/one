use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::execution::ports::{NodeKind, PlanIssue};
use crate::execution::wire::{
    Assignment, ConditionMode, ConditionRuleExpr, ConditionSpec, ExecutionNode, ExecutionPlan,
    InputRef, Materials, NodeSpec, PlanFormatVersion, Requirement, RuleOp, RuleValue,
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

    pub fn all_v2() -> Self {
        let mut caps = Self::all_v1();
        caps.registered_kinds.insert(NodeKind::Condition);
        caps
    }
}

/// Validated in-memory DAG representation of an `ExecutionPlan` (v1 or v2).
#[derive(Debug, Clone)]
pub struct Graph {
    pub nodes: BTreeMap<String, ExecutionNode>,
    pub upstream: BTreeMap<String, BTreeSet<String>>,
    pub downstream: BTreeMap<String, BTreeSet<String>>,
    pub topo_order: Vec<String>,
    pub required_outputs: BTreeMap<String, InputRef>,
    pub completion_requirements: Vec<Requirement>,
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

/// Effective route decision recorded on a completed `NodeSpec::Condition` node (D82).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionDecisionFact {
    pub route_id: String,
    pub attempt_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct NodeFact {
    pub status: Option<NodeFactStatus>,
    pub available_outputs: BTreeSet<String>,
    pub approved_materials: BTreeSet<String>,
    pub selected_route: Option<ConditionDecisionFact>,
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
    Waiting {
        missing: Vec<String>,
    },
    BlockedByFailure {
        root_node_id: String,
    },
    SkippedByCondition {
        condition_id: String,
        condition_attempt_id: String,
        selected_route_id: String,
        node_route_id: String,
    },
    MissingExecutor {
        kind: NodeKind,
    },
    OutOfScope,
}

/// Pure evaluation outcome for a single `Requirement` or `InputRef` (shared by `before_node` and
/// `evaluate_run_completion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequirementStatus {
    Satisfied,
    Waiting(Vec<String>),
    BlockedByFailure(String),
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

/// Validate an `ExecutionPlan` (format v1 or v2) into a cycle-free, topologically sorted `Graph`.
pub fn validate(plan: &ExecutionPlan, caps: &Capabilities) -> Result<Graph, Vec<PlanIssue>> {
    let is_v2 = plan.format_version == PlanFormatVersion::V2;
    let mut issues = Vec::new();
    let mut nodes: BTreeMap<String, ExecutionNode> = BTreeMap::new();
    let mut outputs_by_node: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut condition_routes_by_node: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    if plan.nodes.is_empty() {
        issues.push(PlanIssue {
            node_id: None,
            code: "plan.empty_nodes".to_string(),
            path: "nodes".to_string(),
            related_ids: Vec::new(),
        });
    }

    if !is_v2 && !plan.completion_requirements.is_empty() {
        issues.push(PlanIssue {
            node_id: None,
            code: "plan.v2_feature_in_v1_plan".to_string(),
            path: "completion_requirements".to_string(),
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
        validate_node_spec(
            node,
            idx,
            is_v2,
            caps,
            &mut condition_routes_by_node,
            &mut issues,
        );

        nodes.insert(node.node_id.clone(), node.clone());
    }

    // Collect each node's effective `ConditionRoute` guard path (`condition_id -> route_id`)
    let mut node_condition_paths: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for node in nodes.values() {
        let mut path_map: BTreeMap<String, String> = BTreeMap::new();
        for (p_idx, req) in node.prerequisites.iter().enumerate() {
            if let Requirement::ConditionRoute {
                condition_id,
                route_id,
            } = req
            {
                if let Some(existing) = path_map.get(condition_id) {
                    if existing != route_id {
                        issues.push(PlanIssue {
                            node_id: Some(node.node_id.clone()),
                            code: "plan.conflicting_condition_routes".to_string(),
                            path: format!("nodes[{}].prerequisites[{p_idx}]", node.node_id),
                            related_ids: vec![
                                condition_id.clone(),
                                existing.clone(),
                                route_id.clone(),
                            ],
                        });
                    }
                } else {
                    path_map.insert(condition_id.clone(), route_id.clone());
                }
            }
        }
        node_condition_paths.insert(node.node_id.clone(), path_map);
    }

    let mut upstream: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut downstream: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for id in nodes.keys() {
        upstream.insert(id.clone(), BTreeSet::new());
        downstream.insert(id.clone(), BTreeSet::new());
    }

    let ctx = ValidationContext {
        is_v2,
        nodes: &nodes,
        outputs_by_node: &outputs_by_node,
        condition_routes_by_node: &condition_routes_by_node,
        node_condition_paths: &node_condition_paths,
        caps,
    };

    // Validate edges from prerequisites + inputs
    for node in nodes.values() {
        let base_route_ctx = node_condition_paths
            .get(&node.node_id)
            .cloned()
            .unwrap_or_default();

        for (p_idx, req) in node.prerequisites.iter().enumerate() {
            let mut dep_ids = BTreeSet::new();
            validate_requirement_recursive(
                Some(&node.node_id),
                &format!("nodes[{}].prerequisites[{p_idx}]", node.node_id),
                req,
                &base_route_ctx,
                &ctx,
                &mut dep_ids,
                &mut issues,
            );
            for src in dep_ids {
                if src != node.node_id && nodes.contains_key(&src) {
                    if let Some(u) = upstream.get_mut(&node.node_id) {
                        u.insert(src.clone());
                    }
                    if let Some(d) = downstream.get_mut(&src) {
                        d.insert(node.node_id.clone());
                    }
                }
            }
        }

        for (in_key, input_ref) in &node.inputs {
            let mut dep_ids = BTreeSet::new();
            validate_input_ref_recursive(
                Some(&node.node_id),
                &format!("nodes[{}].inputs.{in_key}", node.node_id),
                input_ref,
                &base_route_ctx,
                &ctx,
                &mut dep_ids,
                &mut issues,
            );
            for src in dep_ids {
                if src != node.node_id && nodes.contains_key(&src) {
                    if let Some(u) = upstream.get_mut(&node.node_id) {
                        u.insert(src.clone());
                    }
                    if let Some(d) = downstream.get_mut(&src) {
                        d.insert(node.node_id.clone());
                    }
                }
            }
        }
    }

    // Validate required_outputs references (unconditional top-level route context)
    let empty_route_ctx = BTreeMap::new();
    for (out_key, input_ref) in &plan.required_outputs {
        let mut dep_ids = BTreeSet::new();
        validate_input_ref_recursive(
            None,
            &format!("required_outputs.{out_key}"),
            input_ref,
            &empty_route_ctx,
            &ctx,
            &mut dep_ids,
            &mut issues,
        );
    }

    // Validate v2 completion_requirements
    for (c_idx, req) in plan.completion_requirements.iter().enumerate() {
        let mut dep_ids = BTreeSet::new();
        validate_requirement_recursive(
            None,
            &format!("completion_requirements[{c_idx}]"),
            req,
            &empty_route_ctx,
            &ctx,
            &mut dep_ids,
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
        completion_requirements: plan.completion_requirements.clone(),
    })
}

struct ValidationContext<'a> {
    is_v2: bool,
    nodes: &'a BTreeMap<String, ExecutionNode>,
    outputs_by_node: &'a BTreeMap<String, BTreeSet<String>>,
    condition_routes_by_node: &'a BTreeMap<String, BTreeSet<String>>,
    node_condition_paths: &'a BTreeMap<String, BTreeMap<String, String>>,
    caps: &'a Capabilities,
}

fn validate_node_spec(
    node: &ExecutionNode,
    idx: usize,
    is_v2: bool,
    caps: &Capabilities,
    condition_routes_by_node: &mut BTreeMap<String, BTreeSet<String>>,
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
        NodeSpec::Condition(spec) => {
            if !is_v2 {
                issues.push(PlanIssue {
                    node_id: Some(node.node_id.clone()),
                    code: "plan.v2_feature_in_v1_plan".to_string(),
                    path: format!("nodes[{idx}].spec"),
                    related_ids: vec!["condition".to_string()],
                });
            }
            let route_ids = validate_condition_spec(node, idx, spec, issues);
            condition_routes_by_node.insert(node.node_id.clone(), route_ids);
        }
    }
}

fn validate_condition_spec(
    node: &ExecutionNode,
    idx: usize,
    spec: &ConditionSpec,
    issues: &mut Vec<PlanIssue>,
) -> BTreeSet<String> {
    let mut route_ids = BTreeSet::new();
    if spec.routes.is_empty() {
        issues.push(PlanIssue {
            node_id: Some(node.node_id.clone()),
            code: "plan.condition_routes_empty".to_string(),
            path: format!("nodes[{idx}].spec.routes"),
            related_ids: Vec::new(),
        });
        return route_ids;
    }

    let mut default_count = 0usize;
    for (r_idx, route) in spec.routes.iter().enumerate() {
        let rid = route.route_id.trim();
        if rid.is_empty() {
            issues.push(PlanIssue {
                node_id: Some(node.node_id.clone()),
                code: "plan.empty_route_id".to_string(),
                path: format!("nodes[{idx}].spec.routes[{r_idx}].route_id"),
                related_ids: Vec::new(),
            });
            continue;
        }
        if !route_ids.insert(rid.to_string()) {
            issues.push(PlanIssue {
                node_id: Some(node.node_id.clone()),
                code: "plan.duplicate_route_id".to_string(),
                path: format!("nodes[{idx}].spec.routes[{r_idx}].route_id"),
                related_ids: vec![rid.to_string()],
            });
        }
        if route.is_default {
            default_count += 1;
            continue;
        }
        match spec.mode {
            ConditionMode::FixedRule => match &route.rule {
                Some(expr) => {
                    validate_rule_expr(
                        &node.node_id,
                        &format!("nodes[{idx}].spec.routes[{r_idx}].rule"),
                        expr,
                        0,
                        issues,
                    );
                }
                None => {
                    issues.push(PlanIssue {
                        node_id: Some(node.node_id.clone()),
                        code: "plan.condition_missing_fixed_rule".to_string(),
                        path: format!("nodes[{idx}].spec.routes[{r_idx}].rule"),
                        related_ids: vec![rid.to_string()],
                    });
                }
            },
            ConditionMode::AiSemantic => {
                let has_criterion = route
                    .criterion
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty())
                    || !route.label.trim().is_empty();
                if !has_criterion {
                    issues.push(PlanIssue {
                        node_id: Some(node.node_id.clone()),
                        code: "plan.condition_missing_semantic_criterion".to_string(),
                        path: format!("nodes[{idx}].spec.routes[{r_idx}].criterion"),
                        related_ids: vec![rid.to_string()],
                    });
                }
            }
        }
    }

    if default_count > 1 {
        issues.push(PlanIssue {
            node_id: Some(node.node_id.clone()),
            code: "plan.multiple_default_routes".to_string(),
            path: format!("nodes[{idx}].spec.routes"),
            related_ids: Vec::new(),
        });
    }

    route_ids
}

/// Validate a restricted deterministic `ConditionRuleExpr` AST at save/compile time (max depth 8).
pub fn validate_rule_expr(
    node_id: &str,
    path: &str,
    expr: &ConditionRuleExpr,
    depth: usize,
    issues: &mut Vec<PlanIssue>,
) {
    const MAX_RULE_DEPTH: usize = 8;
    const MAX_REGEX_LEN: usize = 256;

    if depth > MAX_RULE_DEPTH {
        issues.push(PlanIssue {
            node_id: Some(node_id.to_string()),
            code: "plan.condition_rule_too_deep".to_string(),
            path: path.to_string(),
            related_ids: Vec::new(),
        });
        return;
    }

    match expr {
        ConditionRuleExpr::Predicate { input, op, value } => {
            if input.trim().is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node_id.to_string()),
                    code: "plan.condition_rule_empty_input".to_string(),
                    path: format!("{path}.input"),
                    related_ids: Vec::new(),
                });
            }
            match op {
                RuleOp::Exists | RuleOp::NotExists => {}
                RuleOp::MatchesRegex => match value {
                    Some(RuleValue::Text(pat)) if !pat.trim().is_empty() => {
                        if pat.len() > MAX_REGEX_LEN || Regex::new(pat).is_err() {
                            issues.push(PlanIssue {
                                node_id: Some(node_id.to_string()),
                                code: "plan.condition_rule_invalid_regex".to_string(),
                                path: format!("{path}.value"),
                                related_ids: vec![pat.clone()],
                            });
                        }
                    }
                    _ => {
                        issues.push(PlanIssue {
                            node_id: Some(node_id.to_string()),
                            code: "plan.condition_rule_missing_value".to_string(),
                            path: format!("{path}.value"),
                            related_ids: Vec::new(),
                        });
                    }
                },
                RuleOp::Gt | RuleOp::Gte | RuleOp::Lt | RuleOp::Lte => match value {
                    Some(RuleValue::Integer(_)) => {}
                    Some(RuleValue::Decimal(s))
                        if s.trim().parse::<f64>().is_ok_and(|n| n.is_finite()) => {}
                    _ => {
                        issues.push(PlanIssue {
                            node_id: Some(node_id.to_string()),
                            code: "plan.condition_rule_numeric_value_required".to_string(),
                            path: format!("{path}.value"),
                            related_ids: Vec::new(),
                        });
                    }
                },
                _ => match value {
                    None => {
                        issues.push(PlanIssue {
                            node_id: Some(node_id.to_string()),
                            code: "plan.condition_rule_missing_value".to_string(),
                            path: format!("{path}.value"),
                            related_ids: Vec::new(),
                        });
                    }
                    Some(RuleValue::Decimal(s))
                        if !s.trim().parse::<f64>().is_ok_and(|n| n.is_finite()) =>
                    {
                        issues.push(PlanIssue {
                            node_id: Some(node_id.to_string()),
                            code: "plan.condition_rule_invalid_decimal".to_string(),
                            path: format!("{path}.value"),
                            related_ids: vec![s.clone()],
                        });
                    }
                    Some(_) => {}
                },
            }
        }
        ConditionRuleExpr::All { rules } | ConditionRuleExpr::Any { rules } => {
            if rules.is_empty() {
                issues.push(PlanIssue {
                    node_id: Some(node_id.to_string()),
                    code: "plan.condition_rule_empty_group".to_string(),
                    path: format!("{path}.rules"),
                    related_ids: Vec::new(),
                });
            }
            for (i, sub) in rules.iter().enumerate() {
                validate_rule_expr(node_id, &format!("{path}.rules[{i}]"), sub, depth + 1, issues);
            }
        }
        ConditionRuleExpr::Not { rule } => {
            validate_rule_expr(node_id, &format!("{path}.rule"), rule, depth + 1, issues);
        }
    }
}

fn check_route_reachability(
    owner_node: Option<&str>,
    path: &str,
    src_node_id: &str,
    route_context: &BTreeMap<String, String>,
    ctx: &ValidationContext<'_>,
    issues: &mut Vec<PlanIssue>,
) {
    let Some(src_guards) = ctx.node_condition_paths.get(src_node_id) else {
        return;
    };
    for (cond_id, required_route) in src_guards {
        if route_context.get(cond_id) != Some(required_route) {
            issues.push(PlanIssue {
                node_id: owner_node.map(str::to_string),
                code: "plan.mutually_exclusive_route_dependency".to_string(),
                path: path.to_string(),
                related_ids: vec![
                    src_node_id.to_string(),
                    cond_id.clone(),
                    required_route.clone(),
                ],
            });
        }
    }
}

fn validate_requirement_recursive(
    owner_node: Option<&str>,
    path: &str,
    req: &Requirement,
    route_context: &BTreeMap<String, String>,
    ctx: &ValidationContext<'_>,
    dep_ids: &mut BTreeSet<String>,
    issues: &mut Vec<PlanIssue>,
) {
    match req {
        Requirement::Succeeded { node_id } | Requirement::Approved { node_id, .. } => {
            if owner_node == Some(node_id.as_str()) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.self_dependency".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else if !ctx.nodes.contains_key(node_id) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.missing_prerequisite".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else {
                check_route_reachability(owner_node, path, node_id, route_context, ctx, issues);
                dep_ids.insert(node_id.clone());
            }
        }
        Requirement::Ended { node_id } => {
            if owner_node == Some(node_id.as_str()) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.self_dependency".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else if !ctx.nodes.contains_key(node_id) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.missing_prerequisite".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else {
                dep_ids.insert(node_id.clone());
            }
        }
        Requirement::ConditionRoute {
            condition_id,
            route_id,
        } => {
            if !ctx.is_v2 {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.v2_feature_in_v1_plan".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
            }
            if owner_node == Some(condition_id.as_str()) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.self_dependency".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
                return;
            }
            let Some(declared_routes) = ctx.condition_routes_by_node.get(condition_id) else {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.unknown_condition_node".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
                return;
            };
            if !declared_routes.contains(route_id) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.unknown_condition_route".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone(), route_id.clone()],
                });
                return;
            }
            dep_ids.insert(condition_id.clone());
        }
        Requirement::SelectedRequirements {
            condition_id,
            cases,
        } => {
            if !ctx.is_v2 {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.v2_feature_in_v1_plan".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
            }
            if owner_node == Some(condition_id.as_str()) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.self_dependency".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
                return;
            }
            let Some(declared_routes) = ctx.condition_routes_by_node.get(condition_id) else {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.unknown_condition_node".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
                return;
            };
            check_route_reachability(owner_node, path, condition_id, route_context, ctx, issues);
            dep_ids.insert(condition_id.clone());

            for route_id in declared_routes {
                if !cases.contains_key(route_id) {
                    issues.push(PlanIssue {
                        node_id: owner_node.map(str::to_string),
                        code: "plan.selected_requirements_missing_route".to_string(),
                        path: format!("{path}.cases"),
                        related_ids: vec![condition_id.clone(), route_id.clone()],
                    });
                }
            }
            for (case_route, sub_reqs) in cases {
                if !declared_routes.contains(case_route) {
                    issues.push(PlanIssue {
                        node_id: owner_node.map(str::to_string),
                        code: "plan.unknown_condition_route".to_string(),
                        path: format!("{path}.cases.{case_route}"),
                        related_ids: vec![condition_id.clone(), case_route.clone()],
                    });
                    continue;
                }
                let mut nested_ctx = route_context.clone();
                nested_ctx.insert(condition_id.clone(), case_route.clone());
                for (i, sub) in sub_reqs.iter().enumerate() {
                    validate_requirement_recursive(
                        owner_node,
                        &format!("{path}.cases.{case_route}[{i}]"),
                        sub,
                        &nested_ctx,
                        ctx,
                        dep_ids,
                        issues,
                    );
                }
            }
        }
    }
}

fn validate_input_ref_recursive(
    owner_node: Option<&str>,
    path: &str,
    input_ref: &InputRef,
    route_context: &BTreeMap<String, String>,
    ctx: &ValidationContext<'_>,
    dep_ids: &mut BTreeSet<String>,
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
            } else if let Some(keys) = &ctx.caps.initial_input_keys {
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
            } else if !ctx.nodes.contains_key(node_id) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.missing_upstream_node".to_string(),
                    path: path.to_string(),
                    related_ids: vec![node_id.clone()],
                });
            } else {
                if !ctx
                    .outputs_by_node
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
                check_route_reachability(owner_node, path, node_id, route_context, ctx, issues);
                dep_ids.insert(node_id.clone());
            }
        }
        InputRef::ByRoute {
            condition_id,
            cases,
        } => {
            if !ctx.is_v2 {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.v2_feature_in_v1_plan".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
            }
            if owner_node == Some(condition_id.as_str()) {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.self_dependency".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
                return;
            }
            let Some(declared_routes) = ctx.condition_routes_by_node.get(condition_id) else {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.unknown_condition_node".to_string(),
                    path: path.to_string(),
                    related_ids: vec![condition_id.clone()],
                });
                return;
            };
            check_route_reachability(owner_node, path, condition_id, route_context, ctx, issues);
            dep_ids.insert(condition_id.clone());

            if cases.is_empty() {
                issues.push(PlanIssue {
                    node_id: owner_node.map(str::to_string),
                    code: "plan.by_route_cases_empty".to_string(),
                    path: format!("{path}.cases"),
                    related_ids: vec![condition_id.clone()],
                });
            }
            for (case_route, inner_ref) in cases {
                if !declared_routes.contains(case_route) {
                    issues.push(PlanIssue {
                        node_id: owner_node.map(str::to_string),
                        code: "plan.unknown_condition_route".to_string(),
                        path: format!("{path}.cases.{case_route}"),
                        related_ids: vec![condition_id.clone(), case_route.clone()],
                    });
                    continue;
                }
                let mut nested_ctx = route_context.clone();
                nested_ctx.insert(condition_id.clone(), case_route.clone());
                validate_input_ref_recursive(
                    owner_node,
                    &format!("{path}.cases.{case_route}"),
                    inner_ref,
                    &nested_ctx,
                    ctx,
                    dep_ids,
                    issues,
                );
            }
        }
    }
}

/// Evaluate a single `Requirement` recursively against current `RunFacts` (D82).
pub fn evaluate_requirement(req: &Requirement, facts: &RunFacts) -> RequirementStatus {
    match req {
        Requirement::Succeeded { node_id } => match facts.nodes.get(node_id).and_then(|f| f.status) {
            Some(NodeFactStatus::Completed) => RequirementStatus::Satisfied,
            Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                RequirementStatus::BlockedByFailure(node_id.clone())
            }
            _ => RequirementStatus::Waiting(vec![format!("succeeded:{node_id}")]),
        },
        Requirement::Ended { node_id } => match facts.nodes.get(node_id).and_then(|f| f.status) {
            Some(
                NodeFactStatus::Completed
                | NodeFactStatus::Failed
                | NodeFactStatus::Cancelled
                | NodeFactStatus::Skipped,
            ) => RequirementStatus::Satisfied,
            _ => RequirementStatus::Waiting(vec![format!("ended:{node_id}")]),
        },
        Requirement::Approved {
            node_id,
            material_scope,
        } => {
            let fact = facts.nodes.get(node_id);
            match fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    RequirementStatus::BlockedByFailure(node_id.clone())
                }
                Some(NodeFactStatus::Completed) => {
                    let approved = &fact.map(|f| &f.approved_materials);
                    let mut missing = Vec::new();
                    for mat in material_scope {
                        if !approved.is_some_and(|set| set.contains(mat)) {
                            missing.push(format!("approved:{node_id}:{mat}"));
                        }
                    }
                    if missing.is_empty() {
                        RequirementStatus::Satisfied
                    } else {
                        RequirementStatus::Waiting(missing)
                    }
                }
                _ => RequirementStatus::Waiting(vec![format!("approved:{node_id}")]),
            }
        }
        Requirement::ConditionRoute {
            condition_id,
            route_id,
        } => {
            let fact = facts.nodes.get(condition_id);
            match fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Completed) => {
                    if fact
                        .and_then(|f| f.selected_route.as_ref())
                        .is_some_and(|sel| sel.route_id == *route_id)
                    {
                        RequirementStatus::Satisfied
                    } else {
                        RequirementStatus::Waiting(vec![format!(
                            "condition_route:{condition_id}:{route_id}"
                        )])
                    }
                }
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    RequirementStatus::BlockedByFailure(condition_id.clone())
                }
                _ => RequirementStatus::Waiting(vec![format!(
                    "condition_route:{condition_id}:{route_id}"
                )]),
            }
        }
        Requirement::SelectedRequirements {
            condition_id,
            cases,
        } => {
            let fact = facts.nodes.get(condition_id);
            match fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Completed) => {
                    let Some(sel) = fact.and_then(|f| f.selected_route.as_ref()) else {
                        return RequirementStatus::Waiting(vec![format!(
                            "condition_selection:{condition_id}"
                        )]);
                    };
                    let Some(active_reqs) = cases.get(&sel.route_id) else {
                        return RequirementStatus::BlockedByFailure(condition_id.clone());
                    };
                    let mut missing = Vec::new();
                    for sub in active_reqs {
                        match evaluate_requirement(sub, facts) {
                            RequirementStatus::Satisfied => {}
                            RequirementStatus::BlockedByFailure(root) => {
                                return RequirementStatus::BlockedByFailure(root);
                            }
                            RequirementStatus::Waiting(m) => missing.extend(m),
                        }
                    }
                    if missing.is_empty() {
                        RequirementStatus::Satisfied
                    } else {
                        RequirementStatus::Waiting(missing)
                    }
                }
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    RequirementStatus::BlockedByFailure(condition_id.clone())
                }
                _ => RequirementStatus::Waiting(vec![format!("condition:{condition_id}")]),
            }
        }
    }
}

/// Evaluate a single `InputRef` (including recursive D82 `ByRoute`) against current `RunFacts`.
pub fn evaluate_input_ref(
    in_key: &str,
    input_ref: &InputRef,
    facts: &RunFacts,
) -> RequirementStatus {
    match input_ref {
        InputRef::Initial { input_key } => {
            if facts.initial_inputs.contains(input_key) {
                RequirementStatus::Satisfied
            } else {
                RequirementStatus::Waiting(vec![format!("initial:{input_key}")])
            }
        }
        InputRef::Upstream { node_id, output } => {
            let fact = facts.nodes.get(node_id);
            match fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    RequirementStatus::BlockedByFailure(node_id.clone())
                }
                Some(NodeFactStatus::Completed) => {
                    if fact.is_some_and(|f| f.available_outputs.contains(output)) {
                        RequirementStatus::Satisfied
                    } else {
                        RequirementStatus::Waiting(vec![format!(
                            "input:{in_key}:{node_id}.{output}"
                        )])
                    }
                }
                _ => RequirementStatus::Waiting(vec![format!(
                    "input:{in_key}:{node_id}.{output}"
                )]),
            }
        }
        InputRef::ByRoute {
            condition_id,
            cases,
        } => {
            let fact = facts.nodes.get(condition_id);
            match fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    RequirementStatus::BlockedByFailure(condition_id.clone())
                }
                Some(NodeFactStatus::Completed) => {
                    let Some(sel) = fact.and_then(|f| f.selected_route.as_ref()) else {
                        return RequirementStatus::Waiting(vec![format!(
                            "condition_selection:{condition_id}"
                        )]);
                    };
                    match cases.get(&sel.route_id) {
                        Some(inner) => evaluate_input_ref(in_key, inner, facts),
                        // Route explicitly omitted from `cases` (e.g. empty route produces no material):
                        // does not block downstream join.
                        None => RequirementStatus::Satisfied,
                    }
                }
                _ => RequirementStatus::Waiting(vec![format!(
                    "input:{in_key}:condition:{condition_id}"
                )]),
            }
        }
    }
}

/// Evaluate whether a single node is eligible to be claimed given current `RunFacts` (v1 + D82 v2).
pub fn before_node(node: &ExecutionNode, facts: &RunFacts) -> Eligibility {
    if let Some(allowed) = &facts.allowed_nodes {
        if !allowed.contains(&node.node_id) {
            return Eligibility::OutOfScope;
        }
    }

    // D82 Step 1: Evaluate outer-to-inner `ConditionRoute` guards FIRST!
    // Unselected conditional branches skip IMMEDIATELY with zero executor/input checks.
    for req in &node.prerequisites {
        if let Requirement::ConditionRoute {
            condition_id,
            route_id,
        } = req
        {
            let fact = facts.nodes.get(condition_id);
            match fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Skipped) => {
                    return Eligibility::SkippedByCondition {
                        condition_id: condition_id.clone(),
                        condition_attempt_id: String::new(),
                        selected_route_id: String::new(),
                        node_route_id: route_id.clone(),
                    };
                }
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => {
                    return Eligibility::BlockedByFailure {
                        root_node_id: condition_id.clone(),
                    };
                }
                Some(NodeFactStatus::Completed) => {
                    if let Some(sel) = fact.and_then(|f| f.selected_route.as_ref()) {
                        if sel.route_id != *route_id {
                            return Eligibility::SkippedByCondition {
                                condition_id: condition_id.clone(),
                                condition_attempt_id: sel.attempt_id.clone(),
                                selected_route_id: sel.route_id.clone(),
                                node_route_id: route_id.clone(),
                            };
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let kind = NodeKind::from_spec(&node.spec);
    if !facts.registered_executors.is_empty() && !facts.registered_executors.contains(&kind) {
        return Eligibility::MissingExecutor { kind };
    }

    let mut missing = Vec::new();
    for req in &node.prerequisites {
        match evaluate_requirement(req, facts) {
            RequirementStatus::Satisfied => {}
            RequirementStatus::BlockedByFailure(root) => {
                return Eligibility::BlockedByFailure { root_node_id: root };
            }
            RequirementStatus::Waiting(m) => missing.extend(m),
        }
    }

    for (in_key, input_ref) in &node.inputs {
        match evaluate_input_ref(in_key, input_ref, facts) {
            RequirementStatus::Satisfied => {}
            RequirementStatus::BlockedByFailure(root) => {
                return Eligibility::BlockedByFailure { root_node_id: root };
            }
            RequirementStatus::Waiting(m) => missing.extend(m),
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
        format_version: current_plan.format_version,
        nodes: node_map.into_values().collect(),
        required_outputs: required_outputs.clone(),
        completion_requirements: current_plan.completion_requirements.clone(),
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
