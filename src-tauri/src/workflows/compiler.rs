use std::collections::{BTreeMap, BTreeSet};

use crate::execution::plan::{validate, Capabilities};
use crate::execution::ports::NodeKind;
use crate::execution::wire::{
    AgentSpec, Assignment, Completion, ConditionMode, ConditionRouteSpec, ConditionSpec,
    ExecutionNode, ExecutionPlan, HumanSpec, InitialValue, InputRef, Inputs, MaterialVersion,
    NodeSpec, OutputSpec, PlanFormatVersion, Purpose, Requirement, RunScope, TaskSpec, ToolSpec,
    VersionChoice, WorkflowSpec, V1,
};
use crate::shared::error::{AppError, AppResult};
use crate::workflows::condition_executor::parse_fixed_rule_expression;
use crate::workflows::model::{
    PartialRunSelection, PreviewConditionRoute, PreviewPlanNode, WorkflowDefinition,
    WorkflowPlanPreview, WorkflowStep,
};

/// Output produced by compiling a visual `WorkflowDefinition` into a business-agnostic
/// `ExecutionPlan` + `RunScope` + initial `Inputs` for `ExecutionEngine` (D41 / D42 / D35 / D82).
#[derive(Debug, Clone)]
pub struct CompiledWorkflow {
    pub plan: ExecutionPlan,
    pub scope: RunScope,
    pub inputs: Inputs,
    pub ordered_step_ids: Vec<String>,
    pub partial_range_label: Option<String>,
    pub skipped_branch_note: Option<String>,
}

/// Composable topological frontier used to compile arbitrary multi-level nested
/// Sequential + Parallel + Condition graphs without emitting any synthetic Parallel nodes (`A259`).
#[derive(Debug, Clone)]
enum Frontier {
    Empty,
    Node(String),
    All(Vec<Frontier>),
    Conditional {
        condition_id: String,
        cases: BTreeMap<String, Box<Frontier>>,
    },
}

impl Frontier {
    fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Node(_) => false,
            Self::All(items) => items.iter().all(Self::is_empty),
            Self::Conditional { .. } => false,
        }
    }

    fn to_requirements(&self) -> Vec<Requirement> {
        match self {
            Self::Empty => Vec::new(),
            Self::Node(id) => vec![Requirement::Succeeded {
                node_id: id.clone(),
            }],
            Self::All(items) => items.iter().flat_map(Self::to_requirements).collect(),
            Self::Conditional {
                condition_id,
                cases,
            } => vec![Requirement::SelectedRequirements {
                condition_id: condition_id.clone(),
                cases: cases
                    .iter()
                    .map(|(rid, sub)| (rid.clone(), sub.to_requirements()))
                    .collect(),
            }],
        }
    }

    fn to_input_slots(&self) -> Vec<InputRef> {
        match self {
            Self::Empty => Vec::new(),
            Self::Node(id) => vec![InputRef::Upstream {
                node_id: id.clone(),
                output: "result".to_string(),
            }],
            Self::All(items) => items.iter().flat_map(Self::to_input_slots).collect(),
            Self::Conditional {
                condition_id,
                cases,
            } => {
                let per_route: BTreeMap<String, Vec<InputRef>> = cases
                    .iter()
                    .map(|(rid, sub)| (rid.clone(), sub.to_input_slots()))
                    .collect();
                let max_slots = per_route.values().map(Vec::len).max().unwrap_or(0);
                let mut out = Vec::with_capacity(max_slots);
                for idx in 0..max_slots {
                    let mut slot_cases = BTreeMap::new();
                    for (rid, slots) in &per_route {
                        if let Some(iref) = slots.get(idx) {
                            slot_cases.insert(rid.clone(), Box::new(iref.clone()));
                        }
                    }
                    if !slot_cases.is_empty() {
                        out.push(InputRef::ByRoute {
                            condition_id: condition_id.clone(),
                            cases: slot_cases,
                        });
                    }
                }
                out
            }
        }
    }

    fn collect_v1_leaf_ids(&self, out: &mut Vec<String>) {
        match self {
            Self::Empty => {}
            Self::Node(id) => out.push(id.clone()),
            Self::All(items) => {
                for item in items {
                    item.collect_v1_leaf_ids(out);
                }
            }
            Self::Conditional { cases, .. } => {
                for sub in cases.values() {
                    sub.collect_v1_leaf_ids(out);
                }
            }
        }
    }
}

struct CompileState {
    nodes: Vec<ExecutionNode>,
    ordered_step_ids: Vec<String>,
    seen_node_ids: BTreeSet<String>,
    initial_values: BTreeMap<String, InitialValue>,
    has_conditions: bool,
    condition_stack: Vec<(String, String)>,
    harness_policy: Option<String>,
}

impl CompileState {
    fn register_node_id(&mut self, raw: &str) -> AppResult<String> {
        let node_id = sanitize_node_id(raw, self.nodes.len());
        if !self.seen_node_ids.insert(node_id.clone()) {
            return Err(AppError::with_detail(
                "workflow.duplicate_step_id",
                format!("Duplicate workflow step ID `{node_id}`"),
            ));
        }
        self.ordered_step_ids.push(node_id.clone());
        Ok(node_id)
    }

    fn wire_edges(
        &self,
        prereq_frontier: &Frontier,
        data_frontier: &Frontier,
        always_attach_workflow_input: bool,
    ) -> (Vec<Requirement>, BTreeMap<String, InputRef>) {
        let mut prereqs = Vec::new();
        // D82: outer-to-inner ConditionRoute guards come FIRST
        for (cond_id, route_id) in &self.condition_stack {
            prereqs.push(Requirement::ConditionRoute {
                condition_id: cond_id.clone(),
                route_id: route_id.clone(),
            });
        }
        prereqs.extend(prereq_frontier.to_requirements());

        let mut inputs = BTreeMap::new();
        for (idx, iref) in data_frontier.to_input_slots().into_iter().enumerate() {
            inputs.insert(format!("upstream_{idx}"), iref);
        }
        if (always_attach_workflow_input || data_frontier.is_empty())
            && self.initial_values.contains_key("workflow_input")
        {
            inputs.insert(
                "workflow_input".to_string(),
                InputRef::Initial {
                    input_key: "workflow_input".to_string(),
                },
            );
        }
        (prereqs, inputs)
    }
}

/// Compile a canvas `WorkflowDefinition` (sequential, arbitrary nested parallel fan-out/join,
/// standalone v2 `Condition` branches, tool/MCP, dynamic Agent, human confirmation) + optional
/// `PartialRunSelection` into a validated `ExecutionPlan` executable directly on `ExecutionEngine`.
pub fn compile_workflow(
    wf: &WorkflowDefinition,
    partial: Option<&PartialRunSelection>,
    initial_input: Option<&str>,
) -> AppResult<CompiledWorkflow> {
    if wf.steps.is_empty() {
        return Err(AppError::validation(
            "Workflow must contain at least one step before running",
        ));
    }

    let mut initial_values: BTreeMap<String, InitialValue> = BTreeMap::new();
    if let Some(raw_in) = initial_input.map(str::trim).filter(|s| !s.is_empty()) {
        initial_values.insert(
            "workflow_input".to_string(),
            InitialValue::Text(raw_in.to_string()),
        );
    }

    let harness_policy = wf
        .harness_config
        .as_ref()
        .and_then(|hc| {
            if hc.mode.eq_ignore_ascii_case("fixed") {
                hc.harness
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            } else {
                None
            }
        })
        .or_else(|| {
            let trimmed = wf.harness_policy.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("follow_global")
                || trimmed.eq_ignore_ascii_case("inherit")
            {
                None
            } else {
                Some(trimmed.to_string())
            }
        });

    let mut state = CompileState {
        nodes: Vec::new(),
        ordered_step_ids: Vec::new(),
        seen_node_ids: BTreeSet::new(),
        initial_values,
        has_conditions: false,
        condition_stack: Vec::new(),
        harness_policy,
    };

    let mut prereq_frontier = Frontier::Empty;
    let mut data_frontier = Frontier::Empty;
    compile_sequence(
        &wf.steps,
        &mut prereq_frontier,
        &mut data_frontier,
        &mut state,
    )?;

    if state.nodes.is_empty() {
        return Err(AppError::validation(
            "Compiled workflow produced zero executable nodes",
        ));
    }

    let format_version = if state.has_conditions {
        PlanFormatVersion::V2
    } else {
        PlanFormatVersion::V1
    };

    let completion_requirements = if state.has_conditions {
        prereq_frontier.to_requirements()
    } else {
        Vec::new()
    };

    // Bind final frontier outputs into `plan.required_outputs`
    let mut required_outputs = BTreeMap::new();
    if state.has_conditions {
        for (idx, iref) in data_frontier.to_input_slots().into_iter().enumerate() {
            required_outputs.insert(format!("out_{idx}"), iref);
        }
        if required_outputs.is_empty() {
            if let Frontier::Conditional { condition_id, .. } = &prereq_frontier {
                required_outputs.insert(
                    "decision".to_string(),
                    InputRef::Upstream {
                        node_id: condition_id.clone(),
                        output: "decision".to_string(),
                    },
                );
            }
        }
    } else {
        let mut tail_ids = Vec::new();
        data_frontier.collect_v1_leaf_ids(&mut tail_ids);
        for tail_id in tail_ids {
            required_outputs.insert(
                format!("out_{tail_id}"),
                InputRef::Upstream {
                    node_id: tail_id,
                    output: "result".to_string(),
                },
            );
        }
    }

    let plan = ExecutionPlan {
        format_version,
        nodes: state.nodes,
        required_outputs,
        completion_requirements,
    };

    // Validate compiled DAG strictly via `execution::plan::validate` (v1 + v2 rules)
    let mut caps = Capabilities::all_v2();
    caps.initial_input_keys = Some(state.initial_values.keys().cloned().collect());
    if let Err(issues) = validate(&plan, &caps) {
        let codes: Vec<String> = issues
            .iter()
            .map(|i| format!("{}:{}", i.code, i.path))
            .collect();
        return Err(AppError::with_detail(
            "workflow.plan_validation_failed",
            format!("Compiled workflow DAG validation failed: {}", codes.join(", ")),
        ));
    }

    // Build strict `RunScope` for optional partial range trial runs (`A259`)
    let (scope, partial_range_label) = build_run_scope(&state.ordered_step_ids, &plan, partial)?;

    let inputs = Inputs {
        v: V1,
        values: BTreeMap::new(),
        initial_values: if state.initial_values.is_empty() {
            None
        } else {
            Some(state.initial_values)
        },
    };

    Ok(CompiledWorkflow {
        plan,
        scope,
        inputs,
        ordered_step_ids: state.ordered_step_ids,
        partial_range_label,
        skipped_branch_note: None,
    })
}

/// Pure dry-run execution plan preview (`A23`):
/// Compiles and validates the workflow DAG and resolves every node's input sources, prerequisites,
/// route guards, and partial scope with **ZERO DB writes and ZERO tool / Harness invocations**.
pub fn preview_workflow_plan(
    wf: &WorkflowDefinition,
    partial: Option<&PartialRunSelection>,
    initial_input: Option<&str>,
) -> AppResult<WorkflowPlanPreview> {
    let compiled = compile_workflow(wf, partial, initial_input)?;
    let mut condition_node_count = 0usize;
    let mut in_scope_node_ids = Vec::new();
    let mut preview_nodes = Vec::with_capacity(compiled.plan.nodes.len());

    for node in &compiled.plan.nodes {
        let kind = NodeKind::from_spec(&node.spec);
        let in_scope = compiled.scope.allowed_nodes.is_empty()
            || compiled.scope.allowed_nodes.contains(&node.node_id);
        if in_scope {
            in_scope_node_ids.push(node.node_id.clone());
        }

        let mut route_guards = Vec::new();
        let mut prerequisites = Vec::new();
        for req in &node.prerequisites {
            if let Requirement::ConditionRoute {
                condition_id,
                route_id,
            } = req
            {
                route_guards.push(format!("{condition_id}={route_id}"));
            }
            prerequisites.push(describe_requirement(req));
        }

        let mut input_sources = BTreeMap::new();
        for (k, iref) in &node.inputs {
            input_sources.insert(k.clone(), describe_input_ref(iref));
        }

        let (condition_mode, routes) = match &node.spec {
            NodeSpec::Condition(spec) => {
                condition_node_count += 1;
                let mode_str = match spec.mode {
                    ConditionMode::FixedRule => "fixed_rule",
                    ConditionMode::AiSemantic => "ai_semantic",
                };
                let preview_routes = spec
                    .routes
                    .iter()
                    .map(|r| PreviewConditionRoute {
                        route_id: r.route_id.clone(),
                        label: r.label.clone(),
                        is_default: r.is_default,
                        rule_summary: r
                            .criterion
                            .clone()
                            .or_else(|| r.rule.as_ref().map(|ast| format!("{ast:?}"))),
                    })
                    .collect();
                (Some(mode_str.to_string()), preview_routes)
            }
            _ => (None, Vec::new()),
        };

        preview_nodes.push(PreviewPlanNode {
            node_id: node.node_id.clone(),
            title: node.title.clone(),
            kind: kind.as_str().to_string(),
            in_scope,
            prerequisites,
            input_sources,
            route_guards,
            condition_mode,
            routes,
        });
    }

    Ok(WorkflowPlanPreview {
        workflow_id: wf.id.clone(),
        workflow_name: wf.name.clone(),
        definition_version: wf.version,
        format_version: u32::from(compiled.plan.format_version),
        node_count: compiled.plan.nodes.len(),
        condition_node_count,
        in_scope_node_ids,
        partial_range_label: compiled.partial_range_label,
        required_output_keys: compiled.plan.required_outputs.keys().cloned().collect(),
        nodes: preview_nodes,
    })
}

fn compile_sequence(
    steps: &[WorkflowStep],
    prereq_frontier: &mut Frontier,
    data_frontier: &mut Frontier,
    state: &mut CompileState,
) -> AppResult<()> {
    for step in steps {
        match step.kind.as_str() {
            "parallel" => {
                // A259: Parallel blocks compile directly into concurrent DAG branches & join
                // frontiers with ZERO synthetic `Parallel` execution nodes/attempts/sessions!
                let branches = step.parallel_branches.as_deref().unwrap_or(&[]);
                let mut joined_prereqs = Vec::new();
                let mut joined_data = Vec::new();
                for branch in branches {
                    if branch.steps.is_empty() {
                        continue;
                    }
                    let mut b_prereq = prereq_frontier.clone();
                    let mut b_data = data_frontier.clone();
                    compile_sequence(&branch.steps, &mut b_prereq, &mut b_data, state)?;
                    joined_prereqs.push(b_prereq);
                    joined_data.push(b_data);
                }
                if !joined_prereqs.is_empty() {
                    *prereq_frontier = if joined_prereqs.len() == 1 {
                        joined_prereqs.remove(0)
                    } else {
                        Frontier::All(joined_prereqs)
                    };
                    *data_frontier = if joined_data.len() == 1 {
                        joined_data.remove(0)
                    } else {
                        Frontier::All(joined_data)
                    };
                }
            }
            "condition" => {
                state.has_conditions = true;
                let raw_routes = step.routes.as_deref().unwrap_or(&[]);
                if raw_routes.is_empty() {
                    return Err(AppError::with_detail(
                        "workflow.condition_no_routes",
                        format!("Condition step `{}` must declare at least one route", step.id),
                    ));
                }

                let mode = parse_condition_mode(step.condition_mode.as_deref())?;
                let cond_id = state.register_node_id(&step.id)?;

                let mut seen_route_ids = BTreeSet::new();
                let mut default_count = 0usize;
                let mut compiled_routes = Vec::with_capacity(raw_routes.len());

                for (r_idx, route) in raw_routes.iter().enumerate() {
                    let route_id = sanitize_node_id(&route.id, r_idx);
                    if !seen_route_ids.insert(route_id.clone()) {
                        return Err(AppError::with_detail(
                            "workflow.duplicate_condition_route",
                            format!(
                                "Condition `{cond_id}` contains duplicate route ID `{route_id}`"
                            ),
                        ));
                    }
                    let is_default = route.is_default.unwrap_or(false);
                    if is_default {
                        default_count += 1;
                    }

                    let (rule, criterion) = match mode {
                        ConditionMode::FixedRule => {
                            if is_default {
                                (
                                    None,
                                    non_empty_opt(&route.condition_text)
                                        .or_else(|| non_empty_opt(&route.label)),
                                )
                            } else {
                                let ast = parse_fixed_rule_expression(&route.condition_text)?;
                                (Some(ast), non_empty_opt(&route.condition_text))
                            }
                        }
                        ConditionMode::AiSemantic => (
                            None,
                            non_empty_opt(&route.condition_text)
                                .or_else(|| non_empty_opt(&route.label)),
                        ),
                    };

                    compiled_routes.push(ConditionRouteSpec {
                        route_id,
                        label: if route.label.trim().is_empty() {
                            format!("分支 {}", r_idx + 1)
                        } else {
                            route.label.trim().to_string()
                        },
                        is_default,
                        rule,
                        criterion,
                    });
                }

                if default_count > 1 {
                    return Err(AppError::with_detail(
                        "workflow.multiple_default_routes",
                        format!("Condition `{cond_id}` may declare at most one default route"),
                    ));
                }

                // T-P2-03: Preserve non-default evaluation order first, placing any `isDefault`
                // route at the end of `ConditionSpec.routes` while keeping its original stable `route_id`.
                let mut ordered_routes = Vec::with_capacity(compiled_routes.len());
                let mut default_routes = Vec::new();
                for cr in &compiled_routes {
                    if cr.is_default {
                        default_routes.push(cr.clone());
                    } else {
                        ordered_routes.push(cr.clone());
                    }
                }
                ordered_routes.extend(default_routes);

                let (prereqs, inputs) = state.wire_edges(prereq_frontier, data_frontier, true);
                let cond_node = ExecutionNode {
                    node_id: cond_id.clone(),
                    title: step.title.clone(),
                    prerequisites: prereqs,
                    inputs,
                    outputs: vec![OutputSpec {
                        name: "decision".to_string(),
                        value_type: "route_decision".to_string(),
                    }],
                    spec: NodeSpec::Condition(ConditionSpec {
                        mode,
                        routes: ordered_routes,
                        evaluator_prompt: step
                            .prompt
                            .as_deref()
                            .and_then(non_empty_opt)
                            .or_else(|| non_empty_opt(&step.subtitle)),
                        evaluator_harness: state.harness_policy.clone(),
                    }),
                };
                state.nodes.push(cond_node);

                let pre_cond_data = data_frontier.clone();
                let mut cases_prereq: BTreeMap<String, Box<Frontier>> = BTreeMap::new();
                let mut cases_data: BTreeMap<String, Box<Frontier>> = BTreeMap::new();

                for (raw_route, compiled_route) in raw_routes.iter().zip(compiled_routes.iter()) {
                    let route_id = compiled_route.route_id.clone();
                    if raw_route.steps.is_empty() {
                        cases_prereq.insert(route_id.clone(), Box::new(Frontier::Empty));
                        cases_data.insert(route_id, Box::new(pre_cond_data.clone()));
                    } else {
                        state.condition_stack.push((cond_id.clone(), route_id.clone()));
                        let mut r_prereq = Frontier::Empty;
                        let mut r_data = pre_cond_data.clone();
                        let res =
                            compile_sequence(&raw_route.steps, &mut r_prereq, &mut r_data, state);
                        state.condition_stack.pop();
                        res?;
                        cases_prereq.insert(route_id.clone(), Box::new(r_prereq));
                        cases_data.insert(route_id, Box::new(r_data));
                    }
                }

                *prereq_frontier = Frontier::Conditional {
                    condition_id: cond_id.clone(),
                    cases: cases_prereq,
                };
                *data_frontier = Frontier::Conditional {
                    condition_id: cond_id,
                    cases: cases_data,
                };
            }
            "dynamic_agent" => {
                let node_id = state.register_node_id(&step.id)?;
                let (prereqs, inputs) = state.wire_edges(prereq_frontier, data_frontier, false);
                let role_name = step
                    .agent_role
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(step.title.as_str())
                    .to_string();
                let brief = step
                    .prompt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(step.subtitle.as_str())
                    .to_string();
                let skills = step.attached_skills.clone().unwrap_or_default();

                // D35/D36: Dynamic workflow roles execute via `Assignment::Dynamic`
                // without creating persistent rows in the `agents` table!
                let node = ExecutionNode {
                    node_id: node_id.clone(),
                    title: step.title.clone(),
                    prerequisites: prereqs,
                    inputs,
                    outputs: vec![OutputSpec {
                        name: "result".to_string(),
                        value_type: "text".to_string(),
                    }],
                    spec: NodeSpec::Agent(AgentSpec {
                        assignment: Assignment::Dynamic {
                            role_key: "workflow_specialist".to_string(),
                            name: role_name,
                            specialty: step.subtitle.clone(),
                            template_id: None,
                            extra_prompt: step.input_hint.clone(),
                            skills,
                        },
                        responsibility: step.title.clone(),
                        brief,
                        material_scope: Vec::new(),
                        capabilities: Vec::new(),
                    }),
                };
                state.nodes.push(node);
                *prereq_frontier = Frontier::Node(node_id.clone());
                *data_frontier = Frontier::Node(node_id);
            }
            "human_confirm" => {
                let node_id = state.register_node_id(&step.id)?;
                let (prereqs, inputs) = state.wire_edges(prereq_frontier, data_frontier, false);
                let node = ExecutionNode {
                    node_id: node_id.clone(),
                    title: step.title.clone(),
                    prerequisites: prereqs,
                    inputs,
                    outputs: vec![OutputSpec {
                        name: "result".to_string(),
                        value_type: "approval".to_string(),
                    }],
                    spec: NodeSpec::Human(HumanSpec {
                        purpose: Purpose::Acceptance,
                        assignee: "user".to_string(),
                        actions: vec!["approve".to_string(), "reject".to_string()],
                        material_scope: Vec::new(),
                    }),
                };
                state.nodes.push(node);
                *prereq_frontier = Frontier::Node(node_id.clone());
                *data_frontier = Frontier::Node(node_id);
            }
            "task" => {
                let node_id = state.register_node_id(&step.id)?;
                let (prereqs, mut inputs) = state.wire_edges(prereq_frontier, data_frontier, false);
                let assignment_key = step
                    .delegate_agent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("task:{node_id}"));
                let deliverable = step
                    .prompt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(step.title.as_str())
                    .to_string();
                let mode = step
                    .delegate_creation_mode
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("auto");
                let mode_key = format!("delegate_mode_{node_id}");
                state
                    .initial_values
                    .insert(mode_key.clone(), InitialValue::Text(mode.to_string()));
                inputs.insert(
                    "delegate_creation_mode".to_string(),
                    InputRef::Initial { input_key: mode_key },
                );
                if let Some(agent_id) = step
                    .delegate_agent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let agent_key = format!("delegate_agent_{node_id}");
                    state
                        .initial_values
                        .insert(agent_key.clone(), InitialValue::Text(agent_id.to_string()));
                    inputs.insert(
                        "delegate_agent_id".to_string(),
                        InputRef::Initial {
                            input_key: agent_key,
                        },
                    );
                }
                if let Some(proj_id) = step
                    .delegate_project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let proj_key = format!("delegate_project_{node_id}");
                    state
                        .initial_values
                        .insert(proj_key.clone(), InitialValue::Text(proj_id.to_string()));
                    inputs.insert(
                        "delegate_project_id".to_string(),
                        InputRef::Initial {
                            input_key: proj_key,
                        },
                    );
                }
                let node = ExecutionNode {
                    node_id: node_id.clone(),
                    title: step.title.clone(),
                    prerequisites: prereqs,
                    inputs,
                    outputs: vec![OutputSpec {
                        name: "result".to_string(),
                        value_type: "deliverable".to_string(),
                    }],
                    spec: NodeSpec::Task(TaskSpec {
                        assignment_key,
                        deliverable,
                        completion: Completion::Delivered,
                        required_outputs: BTreeMap::from([(
                            "result".to_string(),
                            VersionChoice::Effective {},
                        )]),
                    }),
                };
                state.nodes.push(node);
                *prereq_frontier = Frontier::Node(node_id.clone());
                *data_frontier = Frontier::Node(node_id);
            }
            "workflow" => {
                let target_wf_id = step
                    .target_workflow_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::with_detail(
                            "workflow.subworkflow_target_missing",
                            format!("Workflow step `{}` must specify `targetWorkflowId`", step.id),
                        )
                    })?
                    .to_string();
                let node_id = state.register_node_id(&step.id)?;
                let (prereqs, inputs) = state.wire_edges(prereq_frontier, data_frontier, false);
                let node = ExecutionNode {
                    node_id: node_id.clone(),
                    title: step.title.clone(),
                    prerequisites: prereqs,
                    inputs,
                    outputs: vec![OutputSpec {
                        name: "result".to_string(),
                        value_type: "workflow_output".to_string(),
                    }],
                    spec: NodeSpec::Workflow(WorkflowSpec {
                        workflow_id: target_wf_id,
                        version: VersionChoice::Effective {},
                        required_outputs: vec!["result".to_string()],
                    }),
                };
                state.nodes.push(node);
                *prereq_frontier = Frontier::Node(node_id.clone());
                *data_frontier = Frontier::Node(node_id);
            }
            "tool" => {
                // Default / `"tool"`: bind plugin MCP capability if `toolSource` looks like `plugin:tool`,
                // otherwise bind built-in local tool helper.
                let node_id = state.register_node_id(&step.id)?;
                let raw_source = step.tool_source.as_deref().map(str::trim).unwrap_or("");
                let (cap_id, op) = if raw_source.contains(':') && !raw_source.contains(' ') {
                    (
                        raw_source.to_string(),
                        step.prompt.clone().unwrap_or_else(|| step.title.clone()),
                    )
                } else {
                    (
                        "builtin:local_tool".to_string(),
                        if raw_source.is_empty() {
                            step.title.clone()
                        } else {
                            raw_source.to_string()
                        },
                    )
                };
                let (prereqs, mut inputs) =
                    state.wire_edges(prereq_frontier, data_frontier, false);
                if let Some(prompt) = step
                    .prompt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let key = format!("prompt_{node_id}");
                    state
                        .initial_values
                        .insert(key.clone(), InitialValue::Text(prompt.to_string()));
                    inputs.insert("text".to_string(), InputRef::Initial { input_key: key });
                }
                let node = ExecutionNode {
                    node_id: node_id.clone(),
                    title: step.title.clone(),
                    prerequisites: prereqs,
                    inputs,
                    outputs: vec![OutputSpec {
                        name: "result".to_string(),
                        value_type: "text".to_string(),
                    }],
                    spec: NodeSpec::Tool(ToolSpec {
                        capability_id: cap_id,
                        operation: op,
                        contract_version: "1".to_string(),
                    }),
                };
                state.nodes.push(node);
                *prereq_frontier = Frontier::Node(node_id.clone());
                *data_frontier = Frontier::Node(node_id);
            }
            unknown => {
                return Err(AppError::with_detail(
                    "workflow.unsupported_step_kind",
                    format!("Unsupported workflow step kind `{unknown}` on step `{}`", step.id),
                ));
            }
        }
    }
    Ok(())
}

fn parse_condition_mode(raw: Option<&str>) -> AppResult<ConditionMode> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(ConditionMode::AiSemantic),
        Some(s) if s.eq_ignore_ascii_case("ai_semantic")
            || s.eq_ignore_ascii_case("ai")
            || s.eq_ignore_ascii_case("semantic") =>
        {
            Ok(ConditionMode::AiSemantic)
        }
        Some(s) if s.eq_ignore_ascii_case("fixed_rule") || s.eq_ignore_ascii_case("rule") => {
            Ok(ConditionMode::FixedRule)
        }
        Some(other) => Err(AppError::with_detail(
            "workflow.invalid_condition_mode",
            format!("Unsupported condition mode `{other}`"),
        )),
    }
}

fn non_empty_opt(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn sanitize_node_id(raw: &str, fallback_idx: usize) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        format!("step_{}", fallback_idx + 1)
    } else {
        cleaned
    }
}

fn collect_upstream_refs_recursive(iref: &InputRef, out: &mut Vec<(String, String)>) {
    match iref {
        InputRef::Initial { .. } => {}
        InputRef::Upstream { node_id, output } => {
            out.push((node_id.clone(), output.clone()));
        }
        InputRef::ByRoute { cases, .. } => {
            for inner in cases.values() {
                collect_upstream_refs_recursive(inner, out);
            }
        }
    }
}

fn extract_node_route_guards(node: &ExecutionNode) -> BTreeMap<String, String> {
    let mut guards = BTreeMap::new();
    for req in &node.prerequisites {
        if let Requirement::ConditionRoute {
            condition_id,
            route_id,
        } = req
        {
            guards.insert(condition_id.clone(), route_id.clone());
        }
    }
    guards
}

fn build_run_scope(
    ordered_step_ids: &[String],
    plan: &ExecutionPlan,
    partial: Option<&PartialRunSelection>,
) -> AppResult<(RunScope, Option<String>)> {
    let empty_scope = || RunScope {
        v: V1,
        start_nodes: Vec::new(),
        end_nodes: Vec::new(),
        allowed_nodes: BTreeSet::new(),
        replacements: BTreeMap::new(),
        approval_refs: Vec::new(),
    };

    let Some(sel) = partial else {
        return Ok((empty_scope(), None));
    };
    let start_raw = sel
        .start_step_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let end_raw = sel
        .end_step_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if start_raw.is_none() && end_raw.is_none() {
        return Ok((empty_scope(), None));
    }

    // A259: Reject missing / unknown partial target steps strictly with ZERO runs started!
    let s_idx = match start_raw {
        Some(raw) => {
            let sid = sanitize_node_id(raw, 0);
            ordered_step_ids
                .iter()
                .position(|id| id == &sid)
                .ok_or_else(|| {
                    AppError::with_detail(
                        "workflow.partial_target_missing",
                        format!("Partial run start step `{raw}` does not exist in workflow"),
                    )
                })?
        }
        None => 0,
    };

    let e_idx = match end_raw {
        Some(raw) => {
            let eid = sanitize_node_id(raw, 0);
            ordered_step_ids
                .iter()
                .position(|id| id == &eid)
                .ok_or_else(|| {
                    AppError::with_detail(
                        "workflow.partial_target_missing",
                        format!("Partial run end step `{raw}` does not exist in workflow"),
                    )
                })?
        }
        None => ordered_step_ids.len().saturating_sub(1),
    };

    if e_idx < s_idx {
        return Err(AppError::with_detail(
            "workflow.partial_range_invalid",
            "Partial run end step appears before start step",
        ));
    }

    let start_node = ordered_step_ids[s_idx].clone();
    let end_node = ordered_step_ids[e_idx].clone();

    // Reject partial selections spanning mutually exclusive condition branches
    if let (Some(sn), Some(en)) = (
        plan.nodes.iter().find(|n| n.node_id == start_node),
        plan.nodes.iter().find(|n| n.node_id == end_node),
    ) {
        let s_guards = extract_node_route_guards(sn);
        let e_guards = extract_node_route_guards(en);
        for (cond_id, s_route) in &s_guards {
            if let Some(e_route) = e_guards.get(cond_id) {
                if s_route != e_route {
                    return Err(AppError::with_detail(
                        "workflow.partial_mutually_exclusive",
                        format!(
                            "Start step `{start_node}` ({cond_id}={s_route}) and end step `{end_node}` ({cond_id}={e_route}) belong to mutually exclusive branches"
                        ),
                    ));
                }
            }
        }
    }

    let allowed: BTreeSet<String> = ordered_step_ids[s_idx..=e_idx].iter().cloned().collect();
    let label = format!("步骤 {} → {}", s_idx + 1, e_idx + 1);

    let mut replacements = BTreeMap::new();
    let replacement_file = sel.replacement_file_name.trim();

    // D54/A150: Check EVERY in-scope node for out-of-scope upstream inputs.
    // If replacement material is supplied, inject it; otherwise reject cleanly with 0 runs started!
    for node in &plan.nodes {
        if !allowed.contains(&node.node_id) {
            continue;
        }
        for (input_name, input_ref) in &node.inputs {
            let mut refs = Vec::new();
            collect_upstream_refs_recursive(input_ref, &mut refs);
            for (up_node_id, output) in refs {
                if !allowed.contains(&up_node_id) {
                    if replacement_file.is_empty() {
                        return Err(AppError::with_detail(
                            "workflow.partial_missing_material",
                            format!(
                                "Partial run step `{}` requires replacement material for skipped upstream `{}.{}`",
                                node.node_id, up_node_id, output
                            ),
                        ));
                    }
                    replacements.insert(
                        format!("{up_node_id}.{output}"),
                        MaterialVersion {
                            resource_kind: "replacement_file".to_string(),
                            resource_id: replacement_file.to_string(),
                            version: "trial_v1".to_string(),
                            unit_id: Some(input_name.clone()),
                            origin: None,
                            verification_ids: Vec::new(),
                        },
                    );
                }
            }
        }
    }

    Ok((
        RunScope {
            v: V1,
            start_nodes: vec![start_node],
            end_nodes: vec![end_node],
            allowed_nodes: allowed,
            replacements,
            approval_refs: Vec::new(),
        },
        Some(label),
    ))
}

fn describe_requirement(req: &Requirement) -> String {
    match req {
        Requirement::Succeeded { node_id } => format!("succeeded:{node_id}"),
        Requirement::Ended { node_id } => format!("ended:{node_id}"),
        Requirement::Approved { node_id, .. } => format!("approved:{node_id}"),
        Requirement::ConditionRoute {
            condition_id,
            route_id,
        } => format!("condition:{condition_id}={route_id}"),
        Requirement::SelectedRequirements {
            condition_id,
            cases,
        } => {
            let parts: Vec<String> = cases
                .iter()
                .map(|(rid, reqs)| {
                    let inner: Vec<String> = reqs.iter().map(describe_requirement).collect();
                    format!("{rid}->[{}]", inner.join(","))
                })
                .collect();
            format!("join({condition_id}: {})", parts.join(" | "))
        }
    }
}

fn describe_input_ref(iref: &InputRef) -> String {
    match iref {
        InputRef::Initial { input_key } => format!("initial:{input_key}"),
        InputRef::Upstream { node_id, output } => format!("upstream:{node_id}.{output}"),
        InputRef::ByRoute {
            condition_id,
            cases,
        } => {
            let parts: Vec<String> = cases
                .iter()
                .map(|(rid, inner)| format!("{rid}->{}", describe_input_ref(inner)))
                .collect();
            format!("by_route({condition_id}: {})", parts.join(" | "))
        }
    }
}
