use std::collections::{BTreeMap, BTreeSet};

use crate::execution::plan::{validate, Capabilities};
use crate::execution::ports::NodeKind;
use crate::execution::wire::{
    AgentSpec, Assignment, ExecutionNode, ExecutionPlan, HumanSpec, InitialValue, InputRef, Inputs,
    MaterialVersion, NodeSpec, OutputSpec, Purpose, Requirement, RunScope, ToolSpec, V1,
};
use crate::shared::error::{AppError, AppResult};
use crate::workflows::model::{PartialRunSelection, WorkflowDefinition, WorkflowStep};

/// Output produced by compiling a visual `WorkflowDefinition` into a business-agnostic
/// `ExecutionPlan` + `RunScope` + initial `Inputs` for `ExecutionEngine` (D41 / D42 / D35).
#[derive(Debug, Clone)]
pub struct CompiledWorkflow {
    pub plan: ExecutionPlan,
    pub scope: RunScope,
    pub inputs: Inputs,
    pub ordered_step_ids: Vec<String>,
    pub partial_range_label: Option<String>,
    pub skipped_branch_note: Option<String>,
}

/// Compile a canvas `WorkflowDefinition` (sequential, parallel fan-out/join, condition branch,
/// tool/MCP, dynamic Agent, human confirmation) + optional `PartialRunSelection` into a validated
/// `ExecutionPlan` executable directly on `ExecutionEngine`.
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

    let mut nodes: Vec<ExecutionNode> = Vec::new();
    let mut ordered_step_ids: Vec<String> = Vec::new();
    let mut initial_values: BTreeMap<String, InitialValue> = BTreeMap::new();
    let mut skipped_notes: Vec<String> = Vec::new();

    if let Some(raw_in) = initial_input.map(str::trim).filter(|s| !s.is_empty()) {
        initial_values.insert(
            "workflow_input".to_string(),
            InitialValue::Text(raw_in.to_string()),
        );
    }

    let mut frontier: Vec<String> = Vec::new();
    compile_sequence(
        &wf.steps,
        &mut frontier,
        &mut nodes,
        &mut ordered_step_ids,
        &mut initial_values,
        &mut skipped_notes,
    )?;

    if nodes.is_empty() {
        return Err(AppError::validation(
            "Compiled workflow produced zero executable nodes",
        ));
    }

    // Bind final frontier outputs into `plan.required_outputs` so `ExecutionEngine` tracks completion
    let mut required_outputs = BTreeMap::new();
    for tail_id in &frontier {
        required_outputs.insert(
            format!("out_{tail_id}"),
            InputRef::Upstream {
                node_id: tail_id.clone(),
                output: "result".to_string(),
            },
        );
    }

    let plan = ExecutionPlan {
        format_version: V1,
        nodes,
        required_outputs,
    };

    // Validate compiled DAG strictly via `execution::plan::validate`
    let mut all_kinds = BTreeSet::new();
    all_kinds.insert(NodeKind::Agent);
    all_kinds.insert(NodeKind::Tool);
    all_kinds.insert(NodeKind::Human);
    all_kinds.insert(NodeKind::Task);
    all_kinds.insert(NodeKind::Workflow);
    let caps = Capabilities {
        registered_kinds: all_kinds,
        allow_unregistered_kinds: false,
        initial_input_keys: Some(initial_values.keys().cloned().collect()),
    };
    if let Err(issues) = validate(&plan, &caps) {
        let codes: Vec<String> = issues.iter().map(|i| format!("{}:{}", i.code, i.path)).collect();
        return Err(AppError::validation(format!(
            "Compiled workflow DAG validation failed: {}",
            codes.join(", ")
        )));
    }

    // Build native `RunScope` for optional partial range trial runs (08-E)
    let (scope, partial_range_label) = build_run_scope(&ordered_step_ids, &plan, partial);

    let inputs = Inputs {
        v: V1,
        values: BTreeMap::new(),
        initial_values: if initial_values.is_empty() {
            None
        } else {
            Some(initial_values)
        },
    };

    Ok(CompiledWorkflow {
        plan,
        scope,
        inputs,
        ordered_step_ids,
        partial_range_label,
        skipped_branch_note: if skipped_notes.is_empty() {
            None
        } else {
            Some(skipped_notes.join(" · "))
        },
    })
}

fn compile_sequence(
    steps: &[WorkflowStep],
    frontier: &mut Vec<String>,
    nodes: &mut Vec<ExecutionNode>,
    ordered_step_ids: &mut Vec<String>,
    initial_values: &mut BTreeMap<String, InitialValue>,
    skipped_notes: &mut Vec<String>,
) -> AppResult<()> {
    for step in steps {
        match step.kind.as_str() {
            "parallel" => {
                // Emit parallel branches fanning out from current `frontier` and joining at tail
                let branches = step.parallel_branches.as_deref().unwrap_or(&[]);
                if branches.is_empty() {
                    let node_id = sanitize_node_id(&step.id, nodes.len());
                    let node = build_tool_node(
                        &node_id,
                        step,
                        frontier,
                        "builtin:local_tool",
                        "parallel_passthrough",
                        initial_values,
                    );
                    nodes.push(node);
                    ordered_step_ids.push(node_id.clone());
                    *frontier = vec![node_id];
                    continue;
                }
                let mut joined_tails = Vec::new();
                for branch in branches {
                    if branch.steps.is_empty() {
                        continue;
                    }
                    let mut branch_frontier = frontier.clone();
                    compile_sequence(
                        &branch.steps,
                        &mut branch_frontier,
                        nodes,
                        ordered_step_ids,
                        initial_values,
                        skipped_notes,
                    )?;
                    joined_tails.extend(branch_frontier);
                }
                if !joined_tails.is_empty() {
                    *frontier = joined_tails;
                }
            }
            "condition" => {
                // Emit condition evaluator node + compile selected primary route deterministically
                let routes = step.routes.as_deref().unwrap_or(&[]);
                let selected_route = routes
                    .iter()
                    .find(|r| !r.is_default.unwrap_or(false))
                    .or_else(|| routes.first());
                let matched_label = selected_route
                    .map(|r| r.label.clone())
                    .unwrap_or_else(|| "命中分支".to_string());
                for other in routes {
                    if selected_route.map(|s| s.id.as_str()) != Some(other.id.as_str()) {
                        skipped_notes.push(format!("未命中已跳过：{}", other.label));
                    }
                }

                let cond_id = sanitize_node_id(&step.id, nodes.len());
                let cond_node = build_tool_node(
                    &cond_id,
                    step,
                    frontier,
                    "builtin:condition_eval",
                    &matched_label,
                    initial_values,
                );
                nodes.push(cond_node);
                ordered_step_ids.push(cond_id.clone());
                *frontier = vec![cond_id];

                if let Some(route) = selected_route {
                    if !route.steps.is_empty() {
                        compile_sequence(
                            &route.steps,
                            frontier,
                            nodes,
                            ordered_step_ids,
                            initial_values,
                            skipped_notes,
                        )?;
                    }
                }
            }
            "dynamic_agent" => {
                let node_id = sanitize_node_id(&step.id, nodes.len());
                let (prereqs, inputs) = wire_upstream(frontier);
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
                nodes.push(node);
                ordered_step_ids.push(node_id.clone());
                *frontier = vec![node_id];
            }
            "human_confirm" => {
                let node_id = sanitize_node_id(&step.id, nodes.len());
                let (prereqs, inputs) = wire_upstream(frontier);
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
                nodes.push(node);
                ordered_step_ids.push(node_id.clone());
                *frontier = vec![node_id];
            }
            _ => {
                // Default / `"tool"`: bind plugin MCP capability if `toolSource` looks like `plugin:tool`,
                // otherwise bind built-in local tool helper.
                let node_id = sanitize_node_id(&step.id, nodes.len());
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
                let node = build_tool_node(
                    &node_id,
                    step,
                    frontier,
                    &cap_id,
                    &op,
                    initial_values,
                );
                nodes.push(node);
                ordered_step_ids.push(node_id.clone());
                *frontier = vec![node_id];
            }
        }
    }
    Ok(())
}

fn build_tool_node(
    node_id: &str,
    step: &WorkflowStep,
    frontier: &[String],
    capability_id: &str,
    operation: &str,
    initial_values: &mut BTreeMap<String, InitialValue>,
) -> ExecutionNode {
    let (prereqs, mut inputs) = wire_upstream(frontier);
    if let Some(prompt) = step.prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let key = format!("prompt_{node_id}");
        initial_values.insert(key.clone(), InitialValue::Text(prompt.to_string()));
        inputs.insert("text".to_string(), InputRef::Initial { input_key: key });
    }
    ExecutionNode {
        node_id: node_id.to_string(),
        title: step.title.clone(),
        prerequisites: prereqs,
        inputs,
        outputs: vec![OutputSpec {
            name: "result".to_string(),
            value_type: "text".to_string(),
        }],
        spec: NodeSpec::Tool(ToolSpec {
            capability_id: capability_id.to_string(),
            operation: operation.to_string(),
            contract_version: "1".to_string(),
        }),
    }
}

fn wire_upstream(frontier: &[String]) -> (Vec<Requirement>, BTreeMap<String, InputRef>) {
    let mut prereqs = Vec::with_capacity(frontier.len());
    let mut inputs = BTreeMap::new();
    for (idx, up_id) in frontier.iter().enumerate() {
        prereqs.push(Requirement::Succeeded {
            node_id: up_id.clone(),
        });
        inputs.insert(
            format!("upstream_{idx}"),
            InputRef::Upstream {
                node_id: up_id.clone(),
                output: "result".to_string(),
            },
        );
    }
    (prereqs, inputs)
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

fn build_run_scope(
    ordered_step_ids: &[String],
    plan: &ExecutionPlan,
    partial: Option<&PartialRunSelection>,
) -> (RunScope, Option<String>) {
    let Some(sel) = partial else {
        return (
            RunScope {
                v: V1,
                start_nodes: Vec::new(),
                end_nodes: Vec::new(),
                allowed_nodes: BTreeSet::new(),
                replacements: BTreeMap::new(),
                approval_refs: Vec::new(),
            },
            None,
        );
    };
    let Some(start_raw) = sel.start_step_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return (
            RunScope {
                v: V1,
                start_nodes: Vec::new(),
                end_nodes: Vec::new(),
                allowed_nodes: BTreeSet::new(),
                replacements: BTreeMap::new(),
                approval_refs: Vec::new(),
            },
            None,
        );
    };

    let start_id = sanitize_node_id(start_raw, 0);
    let end_id = sel
        .end_step_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_node_id(s, 0));

    let s_idx = ordered_step_ids
        .iter()
        .position(|id| id == &start_id)
        .unwrap_or(0);
    let e_idx = end_id
        .as_deref()
        .and_then(|eid| ordered_step_ids.iter().position(|id| id == eid))
        .filter(|idx| *idx >= s_idx)
        .unwrap_or_else(|| ordered_step_ids.len().saturating_sub(1));

    let allowed: BTreeSet<String> = ordered_step_ids[s_idx..=e_idx].iter().cloned().collect();
    let start_node = ordered_step_ids[s_idx].clone();
    let end_node = ordered_step_ids[e_idx].clone();
    let label = format!("步骤 {} → {}", s_idx + 1, e_idx + 1);

    let mut replacements = BTreeMap::new();
    if !sel.replacement_file_name.trim().is_empty() {
        // Inject replacement material for any upstream outputs referenced by the start node
        if let Some(node) = plan.nodes.iter().find(|n| n.node_id == start_node) {
            for (input_name, input_ref) in &node.inputs {
                if let InputRef::Upstream { node_id, output } = input_ref {
                    if !allowed.contains(node_id) {
                        replacements.insert(
                            format!("{node_id}.{output}"),
                            MaterialVersion {
                                resource_kind: "replacement_file".to_string(),
                                resource_id: sel.replacement_file_name.trim().to_string(),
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
    }

    (
        RunScope {
            v: V1,
            start_nodes: vec![start_node],
            end_nodes: vec![end_node],
            allowed_nodes: allowed,
            replacements,
            approval_refs: Vec::new(),
        },
        Some(label),
    )
}
