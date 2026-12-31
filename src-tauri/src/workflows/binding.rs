//! D90 / D49 / D50 On-Demand Smart Binding & Reorder Analyzer (`A133`–`A138`).
//!
//! Core guarantees:
//! 1. **Zero LLM calls for deterministic cases**:
//!    - Fixed type conversions (e.g. `Image -> ImageList` wrap, `Text -> Markdown`, `Date -> String`),
//!    - Simple reordering along a transform chain (`pick_photo -> watermark -> resize -> save_album`),
//!    - Unrelated step edits,
//!    - Explicit order conflicts (e.g. consumer dragged before its sole required producer) ->
//!      immediately reported as `BindingIssue::OrderConflict` with 0 LLM calls.
//! 2. **Strict on-demand AI disambiguation**:
//!    - Only invoked when multiple independent unconsumed upstream outputs match the same required
//!      input type/kind and deterministic rules cannot disambiguate.
//! 3. **Version-pinned stale suggestion guard (`(space_id, workflow_id, definition_version)`)**:
//!    - Late async suggestions for an outdated `definition_version`, different space/workflow,
//!      user-locked field, or moved source step are deterministically discarded and NEVER overwrite
//!      the user's edits or active runs.
//! 4. **D50 User-visible steps vs background glue**:
//!    - Background conversions and field bindings attach inside target step metadata without adding
//!      extra glue steps to the user's visible step list; unresolved ambiguities surface concrete
//!      business-language clarification options.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::workflows::model::{WorkflowDefinition, WorkflowStep};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    Image,
    ImageList,
    Document,
    DocumentList,
    Pdf,
    PdfList,
    Text,
    Markdown,
    Date,
    Json,
    Approval,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixedConversion {
    PassThrough,
    WrapSingleToList,
    UnwrapSingletonList,
    TextToMarkdown,
    DateToIsoString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldContract {
    pub name: String,
    pub label: String,
    pub value_kind: ValueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_tag: Option<String>,
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepIoContract {
    pub step_id: String,
    pub title: String,
    #[serde(default)]
    pub inputs: Vec<FieldContract>,
    #[serde(default)]
    pub outputs: Vec<FieldContract>,
}

/// User-locked or previously applied explicit binding for `(step_id, field_name)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplicitFieldBinding {
    pub step_id: String,
    pub field_name: String,
    pub source_step_id: String,
    pub source_output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion: Option<FixedConversion>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingResolutionMode {
    UserLocked,
    Deterministic,
    FixedConversion,
    SemanticSuggested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedFieldBinding {
    pub step_id: String,
    pub field_name: String,
    pub source_step_id: String,
    pub source_output: String,
    pub conversion: FixedConversion,
    pub mode: BindingResolutionMode,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamCandidate {
    pub source_step_id: String,
    pub source_step_title: String,
    pub source_output: String,
    pub output_label: String,
    pub value_kind: ValueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_tag: Option<String>,
    pub conversion: FixedConversion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BindingIssue {
    OrderConflict {
        step_id: String,
        field_name: String,
        required_producer_id: String,
        required_producer_title: String,
        message: String,
    },
    MissingInput {
        step_id: String,
        field_name: String,
        expected_kind: ValueKind,
        message: String,
    },
    AmbiguousCandidates {
        step_id: String,
        field_name: String,
        candidates: Vec<UpstreamCandidate>,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClarificationQuestion {
    pub step_id: String,
    pub field_name: String,
    pub prompt: String,
    pub options: Vec<String>,
}

/// Async / on-demand semantic suggestion pinned to `(space_id, workflow_id, definition_version)` (`A135`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingSuggestionTicket {
    pub ticket_id: String,
    pub space_id: String,
    pub workflow_id: String,
    pub definition_version: i64,
    pub step_id: String,
    pub field_name: String,
    pub suggested_source_step_id: String,
    pub suggested_source_output: String,
    pub conversion: FixedConversion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ApplyBindingOutcome {
    Applied { binding: ExplicitFieldBinding },
    DiscardedStale { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowBindingReport {
    pub space_id: String,
    pub workflow_id: String,
    pub definition_version: i64,
    /// Exact top-level/nested user-authored step IDs (background glue never adds synthetic steps: D50).
    pub visible_step_ids: Vec<String>,
    /// Steps whose binding inputs were affected relative to an optional prior version.
    pub affected_step_ids: Vec<String>,
    pub bindings: Vec<ResolvedFieldBinding>,
    pub issues: Vec<BindingIssue>,
    pub clarifications: Vec<ClarificationQuestion>,
    pub semantic_calls_made: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticBindingChoice {
    pub source_step_id: String,
    pub source_output: String,
    pub rationale: Option<String>,
}

/// Pluggable on-demand semantic advisor invoked ONLY when deterministic binding encounters
/// multiple genuinely ambiguous upstream candidates (`D90` / `A133`–`A135`).
pub trait SemanticBindingAdvisor: Send + Sync {
    fn disambiguate<'a>(
        &'a self,
        wf: &'a WorkflowDefinition,
        step_id: &'a str,
        step_title: &'a str,
        field: &'a FieldContract,
        candidates: &'a [UpstreamCandidate],
    ) -> BoxFuture<'a, AppResult<Option<SemanticBindingChoice>>>;
}

/// Check whether `from` can be converted deterministically into `to` with **0 LLM calls**.
pub fn deterministic_conversion(from: ValueKind, to: ValueKind) -> Option<FixedConversion> {
    if from == to || to == ValueKind::Any {
        return Some(FixedConversion::PassThrough);
    }
    match (from, to) {
        (ValueKind::Image, ValueKind::ImageList)
        | (ValueKind::Document, ValueKind::DocumentList)
        | (ValueKind::Pdf, ValueKind::PdfList) => Some(FixedConversion::WrapSingleToList),
        (ValueKind::ImageList, ValueKind::Image)
        | (ValueKind::DocumentList, ValueKind::Document)
        | (ValueKind::PdfList, ValueKind::Pdf) => Some(FixedConversion::UnwrapSingletonList),
        (ValueKind::Text, ValueKind::Markdown) | (ValueKind::Markdown, ValueKind::Text) => {
            Some(FixedConversion::TextToMarkdown)
        }
        (ValueKind::Date, ValueKind::Text) | (ValueKind::Date, ValueKind::Markdown) => {
            Some(FixedConversion::DateToIsoString)
        }
        _ => None,
    }
}

/// Infer a default I/O contract for any canvas `WorkflowStep` when no plugin schema override is supplied.
pub fn infer_step_contract(step: &WorkflowStep, is_root: bool) -> StepIoContract {
    let inputs = if is_root {
        Vec::new()
    } else {
        match step.kind.as_str() {
            "human_confirm" => vec![FieldContract {
                name: "draft".to_string(),
                label: "待确认材料".to_string(),
                value_kind: ValueKind::Any,
                semantic_tag: None,
                required: true,
            }],
            "condition" => vec![FieldContract {
                name: "upstream_payload".to_string(),
                label: "分流判断材料".to_string(),
                value_kind: ValueKind::Any,
                semantic_tag: None,
                required: false,
            }],
            _ => vec![FieldContract {
                name: "upstream_0".to_string(),
                label: "上游产出".to_string(),
                value_kind: ValueKind::Any,
                semantic_tag: None,
                required: false,
            }],
        }
    };

    let outputs = match step.kind.as_str() {
        "human_confirm" => vec![FieldContract {
            name: "result".to_string(),
            label: "已确认定稿".to_string(),
            value_kind: ValueKind::Approval,
            semantic_tag: Some("approved_draft".to_string()),
            required: true,
        }],
        "condition" => vec![FieldContract {
            name: "decision".to_string(),
            label: "分流结果".to_string(),
            value_kind: ValueKind::Text,
            semantic_tag: Some("route_decision".to_string()),
            required: true,
        }],
        _ => vec![FieldContract {
            name: "result".to_string(),
            label: format!("{} 产出", step.title),
            value_kind: ValueKind::Text,
            semantic_tag: None,
            required: true,
        }],
    };

    StepIoContract {
        step_id: step.id.clone(),
        title: step.title.clone(),
        inputs,
        outputs,
    }
}

#[derive(Debug, Clone)]
struct ProducedOutput {
    step_id: String,
    step_title: String,
    output: FieldContract,
}

/// Pure deterministic binding & reorder analysis (ZERO LLM calls, ZERO side effects).
/// Identifies deterministic bindings, fixed conversions, user-locked bindings, order conflicts,
/// missing inputs, and genuinely ambiguous multi-candidate fields.
pub fn analyze_workflow_bindings(
    wf: &WorkflowDefinition,
    explicit_bindings: &[ExplicitFieldBinding],
    contract_overrides: &BTreeMap<String, StepIoContract>,
    previous_steps: Option<&[WorkflowStep]>,
) -> WorkflowBindingReport {
    let flat_steps = flatten_executable_steps(&wf.steps);
    let visible_step_ids: Vec<String> = flat_steps.iter().map(|s| s.id.clone()).collect();

    // Build effective contracts for every step
    let mut contracts: BTreeMap<String, StepIoContract> = BTreeMap::new();
    for (idx, step) in flat_steps.iter().enumerate() {
        let c = contract_overrides
            .get(&step.id)
            .cloned()
            .unwrap_or_else(|| infer_step_contract(step, idx == 0));
        contracts.insert(step.id.clone(), c);
    }

    // Index all outputs across the entire workflow so we can distinguish "exists later" (OrderConflict)
    // from "missing completely" (MissingInput) with 0 LLM calls.
    let mut all_producers_by_step: BTreeMap<String, (usize, StepIoContract)> = BTreeMap::new();
    for (idx, step) in flat_steps.iter().enumerate() {
        if let Some(c) = contracts.get(&step.id) {
            all_producers_by_step.insert(step.id.clone(), (idx, c.clone()));
        }
    }

    let explicit_map: BTreeMap<(String, String), &ExplicitFieldBinding> = explicit_bindings
        .iter()
        .map(|b| ((b.step_id.clone(), b.field_name.clone()), b))
        .collect();

    let prev_order_index: BTreeMap<String, usize> = previous_steps
        .map(|ps| {
            flatten_executable_steps(ps)
                .into_iter()
                .enumerate()
                .map(|(i, s)| (s.id, i))
                .collect()
        })
        .unwrap_or_default();

    let mut affected_step_ids = Vec::new();
    let mut bindings = Vec::new();
    let mut issues = Vec::new();
    let mut clarifications = Vec::new();

    // Walk in topological order tracking available outputs & which outputs were superseded by
    // same-kind sequential transformations (e.g. pick_photo -> watermark -> resize!).
    let mut available_outputs: Vec<ProducedOutput> = Vec::new();
    let mut superseded_outputs: BTreeSet<(String, String)> = BTreeSet::new();

    for (idx, step) in flat_steps.iter().enumerate() {
        let Some(contract) = contracts.get(&step.id) else {
            continue;
        };

        let order_changed = previous_steps.is_some()
            && prev_order_index.get(&step.id).copied() != Some(idx);
        let mut step_affected = order_changed;

        // Track whether THIS step encountered an unresolved OrderConflict / MissingInput
        let issues_before_step = issues.len();
        // Track which upstream outputs THIS step consumes so same-kind transforms supersede them
        let mut consumed_by_this_step: Vec<(String, String, ValueKind)> = Vec::new();

        for input in &contract.inputs {
            // 1. Check explicit / user-locked binding first
            if let Some(explicit) = explicit_map.get(&(step.id.clone(), input.name.clone())) {
                let upstream_match = available_outputs.iter().find(|p| {
                    p.step_id == explicit.source_step_id && p.output.name == explicit.source_output
                });
                if let Some(prod) = upstream_match {
                    let conv = explicit
                        .conversion
                        .or_else(|| deterministic_conversion(prod.output.value_kind, input.value_kind))
                        .unwrap_or(FixedConversion::PassThrough);
                    bindings.push(ResolvedFieldBinding {
                        step_id: step.id.clone(),
                        field_name: input.name.clone(),
                        source_step_id: explicit.source_step_id.clone(),
                        source_output: explicit.source_output.clone(),
                        conversion: conv,
                        mode: if explicit.locked {
                            BindingResolutionMode::UserLocked
                        } else if conv == FixedConversion::PassThrough {
                            BindingResolutionMode::Deterministic
                        } else {
                            BindingResolutionMode::FixedConversion
                        },
                        locked: explicit.locked,
                    });
                    consumed_by_this_step.push((
                        prod.step_id.clone(),
                        prod.output.name.clone(),
                        prod.output.value_kind,
                    ));
                    continue;
                } else if explicit.locked {
                    // User-locked producer moved AFTER consumer or removed -> deterministic conflict!
                    step_affected = true;
                    if let Some((prod_idx, prod_contract)) =
                        all_producers_by_step.get(&explicit.source_step_id)
                    {
                        if *prod_idx > idx {
                            issues.push(BindingIssue::OrderConflict {
                                step_id: step.id.clone(),
                                field_name: input.name.clone(),
                                required_producer_id: prod_contract.step_id.clone(),
                                required_producer_title: prod_contract.title.clone(),
                                message: format!(
                                    "请把「{}」移到「{}」前面",
                                    prod_contract.title, contract.title
                                ),
                            });
                            continue;
                        }
                    }
                    issues.push(BindingIssue::MissingInput {
                        step_id: step.id.clone(),
                        field_name: input.name.clone(),
                        expected_kind: input.value_kind,
                        message: format!(
                            "步骤「{}」锁定的来源「{}」当前不可用",
                            contract.title, explicit.source_step_id
                        ),
                    });
                    continue;
                }
            }

            // 2. Collect all reachable compatible upstream outputs
            let mut candidates: Vec<UpstreamCandidate> = Vec::new();
            for prod in &available_outputs {
                if let Some(conv) = deterministic_conversion(prod.output.value_kind, input.value_kind)
                {
                    candidates.push(UpstreamCandidate {
                        source_step_id: prod.step_id.clone(),
                        source_step_title: prod.step_title.clone(),
                        source_output: prod.output.name.clone(),
                        output_label: prod.output.label.clone(),
                        value_kind: prod.output.value_kind,
                        semantic_tag: prod.output.semantic_tag.clone(),
                        conversion: conv,
                    });
                }
            }

            // 2a. Semantic tag narrowing (deterministic, 0 LLM calls)
            if let Some(ref want_tag) = input.semantic_tag {
                let tag_matched: Vec<UpstreamCandidate> = candidates
                    .iter()
                    .filter(|c| c.semantic_tag.as_deref() == Some(want_tag.as_str()))
                    .cloned()
                    .collect();
                if !tag_matched.is_empty() {
                    candidates = tag_matched;
                }
            }

            // 2b. Filter out outputs already superseded by a downstream same-kind transform
            //     (e.g. pick_photo -> watermark -> resize: resize supersedes watermark's raw output!)
            if candidates.len() > 1 {
                let active_frontier: Vec<UpstreamCandidate> = candidates
                    .iter()
                    .filter(|c| {
                        !superseded_outputs
                            .contains(&(c.source_step_id.clone(), c.source_output.clone()))
                    })
                    .cloned()
                    .collect();
                if !active_frontier.is_empty() {
                    candidates = active_frontier;
                }
            }

            // 2c. Prefer direct PassThrough match over lossy conversions when unambiguous
            if candidates.len() > 1 {
                let direct: Vec<UpstreamCandidate> = candidates
                    .iter()
                    .filter(|c| c.conversion == FixedConversion::PassThrough)
                    .cloned()
                    .collect();
                if direct.len() == 1 {
                    candidates = direct;
                }
            }

            match candidates.len() {
                0 => {
                    if !input.required {
                        continue;
                    }
                    step_affected = true;
                    // Check if a LATER step produces this type -> OrderConflict (0 LLM calls!)
                    let later_producer = all_producers_by_step.values().find(|(p_idx, p_c)| {
                        *p_idx > idx
                            && p_c.outputs.iter().any(|o| {
                                deterministic_conversion(o.value_kind, input.value_kind).is_some()
                            })
                    });
                    if let Some((_, prod_c)) = later_producer {
                        issues.push(BindingIssue::OrderConflict {
                            step_id: step.id.clone(),
                            field_name: input.name.clone(),
                            required_producer_id: prod_c.step_id.clone(),
                            required_producer_title: prod_c.title.clone(),
                            message: format!(
                                "请把「{}」移到「{}」前面",
                                prod_c.title, contract.title
                            ),
                        });
                    } else {
                        issues.push(BindingIssue::MissingInput {
                            step_id: step.id.clone(),
                            field_name: input.name.clone(),
                            expected_kind: input.value_kind,
                            message: format!(
                                "步骤「{}」缺少必需输入「{}」",
                                contract.title, input.label
                            ),
                        });
                        clarifications.push(ClarificationQuestion {
                            step_id: step.id.clone(),
                            field_name: input.name.clone(),
                            prompt: format!(
                                "「{}」需要「{}」，请指定来源或补充前置步骤。",
                                contract.title, input.label
                            ),
                            options: Vec::new(),
                        });
                    }
                }
                1 => {
                    let chosen = &candidates[0];
                    let mode = if chosen.conversion == FixedConversion::PassThrough {
                        BindingResolutionMode::Deterministic
                    } else {
                        BindingResolutionMode::FixedConversion
                    };
                    bindings.push(ResolvedFieldBinding {
                        step_id: step.id.clone(),
                        field_name: input.name.clone(),
                        source_step_id: chosen.source_step_id.clone(),
                        source_output: chosen.source_output.clone(),
                        conversion: chosen.conversion,
                        mode,
                        locked: false,
                    });
                    consumed_by_this_step.push((
                        chosen.source_step_id.clone(),
                        chosen.source_output.clone(),
                        chosen.value_kind,
                    ));
                }
                _ => {
                    step_affected = true;
                    let opts: Vec<String> = candidates
                        .iter()
                        .map(|c| format!("{} · {}", c.source_step_title, c.output_label))
                        .collect();
                    clarifications.push(ClarificationQuestion {
                        step_id: step.id.clone(),
                        field_name: input.name.clone(),
                        prompt: format!(
                            "「{}」的「{}」有多个候选来源，请选择要使用哪一份？",
                            contract.title, input.label
                        ),
                        options: opts,
                    });
                    issues.push(BindingIssue::AmbiguousCandidates {
                        step_id: step.id.clone(),
                        field_name: input.name.clone(),
                        candidates,
                        message: format!(
                            "步骤「{}」的输入「{}」存在多份同类型候选材料，需要按需语义确认或手动选择",
                            contract.title, input.label
                        ),
                    });
                }
            }
        }

        let step_has_hard_issue = issues[issues_before_step..].iter().any(|iss| {
            matches!(
                iss,
                BindingIssue::OrderConflict { .. } | BindingIssue::MissingInput { .. }
            )
        });

        // If this step is valid and consumes an upstream output of kind K AND emits an output of
        // the same kind K, mark that upstream output superseded in the sequential transform chain!
        if !step_has_hard_issue {
            for (src_id, src_out, consumed_kind) in consumed_by_this_step {
                let emits_same_kind = contract
                    .outputs
                    .iter()
                    .any(|o| o.value_kind == consumed_kind);
                if emits_same_kind {
                    superseded_outputs.insert((src_id, src_out));
                }
            }

            for out in &contract.outputs {
                available_outputs.push(ProducedOutput {
                    step_id: step.id.clone(),
                    step_title: contract.title.clone(),
                    output: out.clone(),
                });
            }
        }

        if step_affected {
            affected_step_ids.push(step.id.clone());
        }
    }

    WorkflowBindingReport {
        space_id: wf.space_id.clone(),
        workflow_id: wf.id.clone(),
        definition_version: wf.version,
        visible_step_ids,
        affected_step_ids,
        bindings,
        issues,
        clarifications,
        semantic_calls_made: 0,
    }
}

/// Run deterministic analysis FIRST, then invoke `advisor` **strictly on-demand** ONLY for
/// remaining `BindingIssue::AmbiguousCandidates` fields (`D90` / `A133`–`A135`).
/// Returns both the updated report AND version-pinned `BindingSuggestionTicket`s ready for
/// stale-safe application via [`apply_binding_suggestion`].
pub async fn resolve_bindings_on_demand(
    wf: &WorkflowDefinition,
    explicit_bindings: &[ExplicitFieldBinding],
    contract_overrides: &BTreeMap<String, StepIoContract>,
    previous_steps: Option<&[WorkflowStep]>,
    advisor: Option<&dyn SemanticBindingAdvisor>,
) -> AppResult<(WorkflowBindingReport, Vec<BindingSuggestionTicket>)> {
    let mut report =
        analyze_workflow_bindings(wf, explicit_bindings, contract_overrides, previous_steps);
    // D90 / A134: If deterministic analysis already found a structural OrderConflict, report it
    // immediately with ZERO LLM calls instead of guessing bindings on an inverted graph!
    if report
        .issues
        .iter()
        .any(|i| matches!(i, BindingIssue::OrderConflict { .. }))
    {
        return Ok((report, Vec::new()));
    }
    let Some(advisor) = advisor else {
        return Ok((report, Vec::new()));
    };

    let flat_steps = flatten_executable_steps(&wf.steps);
    let mut contracts: BTreeMap<String, StepIoContract> = BTreeMap::new();
    for (idx, step) in flat_steps.iter().enumerate() {
        let c = contract_overrides
            .get(&step.id)
            .cloned()
            .unwrap_or_else(|| infer_step_contract(step, idx == 0));
        contracts.insert(step.id.clone(), c);
    }

    let mut tickets = Vec::new();
    let mut resolved_issue_indices = BTreeSet::new();

    for (idx, issue) in report.issues.iter().enumerate() {
        let BindingIssue::AmbiguousCandidates {
            step_id,
            field_name,
            candidates,
            ..
        } = issue
        else {
            continue;
        };

        let Some(contract) = contracts.get(step_id) else {
            continue;
        };
        let Some(field) = contract.inputs.iter().find(|f| f.name == *field_name) else {
            continue;
        };

        report.semantic_calls_made += 1;
        let choice = advisor
            .disambiguate(wf, step_id, &contract.title, field, candidates)
            .await?;

        if let Some(choice) = choice {
            // Host guardrail: verify the advisor chose a genuine candidate from the authorized list!
            if let Some(valid_cand) = candidates.iter().find(|c| {
                c.source_step_id == choice.source_step_id && c.source_output == choice.source_output
            }) {
                tickets.push(BindingSuggestionTicket {
                    ticket_id: uid("bsug"),
                    space_id: wf.space_id.clone(),
                    workflow_id: wf.id.clone(),
                    definition_version: wf.version,
                    step_id: step_id.clone(),
                    field_name: field_name.clone(),
                    suggested_source_step_id: valid_cand.source_step_id.clone(),
                    suggested_source_output: valid_cand.source_output.clone(),
                    conversion: valid_cand.conversion,
                    rationale: choice.rationale,
                });
                report.bindings.push(ResolvedFieldBinding {
                    step_id: step_id.clone(),
                    field_name: field_name.clone(),
                    source_step_id: valid_cand.source_step_id.clone(),
                    source_output: valid_cand.source_output.clone(),
                    conversion: valid_cand.conversion,
                    mode: BindingResolutionMode::SemanticSuggested,
                    locked: false,
                });
                resolved_issue_indices.insert(idx);
            }
        }
    }

    if !resolved_issue_indices.is_empty() {
        let mut resolved_keys = BTreeSet::new();
        for &idx in &resolved_issue_indices {
            if let Some(BindingIssue::AmbiguousCandidates {
                step_id,
                field_name,
                ..
            }) = report.issues.get(idx)
            {
                resolved_keys.insert((step_id.clone(), field_name.clone()));
            }
        }
        report.issues = report
            .issues
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !resolved_issue_indices.contains(i))
            .map(|(_, v)| v)
            .collect();
        report
            .clarifications
            .retain(|q| !resolved_keys.contains(&(q.step_id.clone(), q.field_name.clone())));
    }

    Ok((report, tickets))
}

/// Apply an asynchronous/on-demand `BindingSuggestionTicket` to the current workflow draft (`A135`).
/// Enforces strict `(space_id, workflow_id, definition_version)` equality, respects user-locked
/// fields, and re-verifies topological upstream reachability so stale suggestions NEVER overwrite
/// newer drags or manual edits!
pub fn apply_binding_suggestion(
    current_wf: &WorkflowDefinition,
    explicit_bindings: &mut Vec<ExplicitFieldBinding>,
    ticket: &BindingSuggestionTicket,
) -> ApplyBindingOutcome {
    if current_wf.space_id != ticket.space_id {
        return ApplyBindingOutcome::DiscardedStale {
            reason: "space_id_mismatch".to_string(),
        };
    }
    if current_wf.id != ticket.workflow_id {
        return ApplyBindingOutcome::DiscardedStale {
            reason: "workflow_id_mismatch".to_string(),
        };
    }
    if current_wf.version != ticket.definition_version {
        return ApplyBindingOutcome::DiscardedStale {
            reason: format!(
                "definition_version_mismatch:expected={},current={}",
                ticket.definition_version, current_wf.version
            ),
        };
    }

    // Never overwrite a field manually locked by the user!
    if explicit_bindings
        .iter()
        .any(|b| b.step_id == ticket.step_id && b.field_name == ticket.field_name && b.locked)
    {
        return ApplyBindingOutcome::DiscardedStale {
            reason: "field_locked_by_user".to_string(),
        };
    }

    // Re-verify topological ordering: suggested producer MUST precede consumer in current draft!
    let flat = flatten_executable_steps(&current_wf.steps);
    let src_pos = flat
        .iter()
        .position(|s| s.id == ticket.suggested_source_step_id);
    let dst_pos = flat.iter().position(|s| s.id == ticket.step_id);
    match (src_pos, dst_pos) {
        (Some(sp), Some(dp)) if sp < dp => {}
        _ => {
            return ApplyBindingOutcome::DiscardedStale {
                reason: "source_no_longer_upstream".to_string(),
            };
        }
    }

    let applied = ExplicitFieldBinding {
        step_id: ticket.step_id.clone(),
        field_name: ticket.field_name.clone(),
        source_step_id: ticket.suggested_source_step_id.clone(),
        source_output: ticket.suggested_source_output.clone(),
        conversion: Some(ticket.conversion),
        locked: false,
    };
    explicit_bindings
        .retain(|b| !(b.step_id == applied.step_id && b.field_name == applied.field_name));
    explicit_bindings.push(applied.clone());

    ApplyBindingOutcome::Applied { binding: applied }
}

fn flatten_executable_steps(steps: &[WorkflowStep]) -> Vec<WorkflowStep> {
    let mut out = Vec::new();
    for step in steps {
        match step.kind.as_str() {
            "parallel" => {
                if let Some(ref branches) = step.parallel_branches {
                    for b in branches {
                        out.extend(flatten_executable_steps(&b.steps));
                    }
                }
            }
            "condition" => {
                out.push(step.clone());
                if let Some(ref routes) = step.routes {
                    for r in routes {
                        out.extend(flatten_executable_steps(&r.steps));
                    }
                }
            }
            _ => out.push(step.clone()),
        }
    }
    out
}
