use std::collections::HashSet;

use crate::domain::activity::StepKind;
use crate::domain::orchestration::directives::strip_self_directives;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::verdict_parser::ParsedReviewVerdict;
use crate::domain::work::{WorkOrder, WorkStageKind};
use crate::shared::text::{clean_short, take_chars};

pub const MAX_WORK_SELF_DIGEST_CHARS: usize = 680;
pub const MAX_REVIEW_SELF_DIGEST_CHARS: usize = 520;

/// Compact, provider-agnostic execution memory distilled from a completed WorkOrder so
/// returning room agents immediately recall what they did, which files/tools they touched,
/// and what caveats remain — without importing raw multi-step tool logs into the room session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkSelfMemoryDigest {
    pub digest: String,
    pub executor_agent_ids: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str, max_items: usize) {
    if list.len() >= max_items {
        return;
    }
    let val = raw.trim();
    if val.is_empty() {
        return;
    }
    if seen.insert(val.to_string()) {
        list.push(val.to_string());
    }
}

/// Distill a Produce/Action/Knowledge WorkOrder into a compact first-person memory payload
/// alongside the deduplicated IDs of every agent who executed work in the order.
pub fn build_work_self_digest(
    order: &WorkOrder,
    conclusion_body: &str,
    locale: PromptLocale,
) -> WorkSelfMemoryDigest {
    let mut executor_agent_ids: Vec<String> = Vec::new();
    let mut exec_seen: HashSet<String> = HashSet::new();
    let mut artifact_paths: Vec<String> = Vec::new();
    let mut art_seen: HashSet<String> = HashSet::new();
    let mut edited_paths: Vec<String> = Vec::new();
    let mut edit_seen: HashSet<String> = HashSet::new();
    let mut mcp_tools: Vec<String> = Vec::new();
    let mut mcp_seen: HashSet<String> = HashSet::new();
    let mut unit_summaries: Vec<String> = Vec::new();
    let mut total_steps: usize = 0;

    if !order.parent_agent_id.trim().is_empty() {
        push_unique(&mut executor_agent_ids, &mut exec_seen, &order.parent_agent_id, 16);
    }

    for st in &order.stages {
        if st.stage_kind != WorkStageKind::Produce {
            continue;
        }
        for u in &st.units {
            push_unique(&mut executor_agent_ids, &mut exec_seen, &u.agent_id, 16);
            if !u.summary.trim().is_empty() {
                unit_summaries.push(strip_self_directives(&u.summary));
            }
            for a in &u.latest_artifacts {
                let p = a.relative_path.trim();
                if !p.is_empty() {
                    push_unique(
                        &mut artifact_paths,
                        &mut art_seen,
                        &format!("[{}] {}", a.change_kind, p),
                        6,
                    );
                }
            }
            for step in &u.activity_steps {
                if step.kind == StepKind::Phase || step.kind == StepKind::Thinking {
                    continue;
                }
                total_steps += 1;
                match step.kind {
                    StepKind::Edit => {
                        let target = if !step.file_path.trim().is_empty() {
                            step.file_path.trim()
                        } else {
                            step.title.trim()
                        };
                        push_unique(&mut edited_paths, &mut edit_seen, target, 5);
                    }
                    StepKind::Mcp => {
                        push_unique(&mut mcp_tools, &mut mcp_seen, &step.title, 4);
                    }
                    _ => {}
                }
            }
        }
    }

    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };
    let raw_outcome = if !conclusion_body.trim().is_empty() {
        strip_self_directives(conclusion_body)
    } else {
        unit_summaries.join("；")
    };
    let concise_outcome = clean_short(&raw_outcome, 420, code_marker);

    let mut parts: Vec<String> = Vec::new();
    if !concise_outcome.is_empty() {
        parts.push(concise_outcome);
    }

    let mut footprint: Vec<String> = Vec::new();
    if total_steps > 0 {
        footprint.push(match locale {
            PromptLocale::ZhCn => format!("执行步骤 {total_steps} 步"),
            PromptLocale::EnUs => format!("{total_steps} execution steps"),
        });
    }
    if !artifact_paths.is_empty() {
        footprint.push(match locale {
            PromptLocale::ZhCn => format!("产物：{}", artifact_paths.join("、")),
            PromptLocale::EnUs => format!("Artifacts: {}", artifact_paths.join(", ")),
        });
    } else if !edited_paths.is_empty() {
        footprint.push(match locale {
            PromptLocale::ZhCn => format!("编辑文件：{}", edited_paths.join("、")),
            PromptLocale::EnUs => format!("Edited files: {}", edited_paths.join(", ")),
        });
    }
    if !mcp_tools.is_empty() {
        footprint.push(match locale {
            PromptLocale::ZhCn => format!("调用工具：{}", mcp_tools.join("、")),
            PromptLocale::EnUs => format!("MCP tools: {}", mcp_tools.join(", ")),
        });
    }
    if !order.delivery_summary.trim().is_empty() {
        footprint.push(match locale {
            PromptLocale::ZhCn => format!("交付：{}", take_chars(order.delivery_summary.trim(), 90)),
            PromptLocale::EnUs => format!("Delivery: {}", take_chars(order.delivery_summary.trim(), 90)),
        });
    }

    if !footprint.is_empty() {
        let sep = match locale {
            PromptLocale::ZhCn => "｜",
            PromptLocale::EnUs => " | ",
        };
        parts.push(footprint.join(sep));
    }

    let joiner = match locale {
        PromptLocale::ZhCn => " — ",
        PromptLocale::EnUs => " — ",
    };
    let digest = take_chars(&parts.join(joiner), MAX_WORK_SELF_DIGEST_CHARS);

    WorkSelfMemoryDigest {
        digest,
        executor_agent_ids,
    }
}

/// Distill a Review/QA stage into a compact self-memory payload for the reviewing agent(s).
pub fn build_review_self_digest(
    order: &WorkOrder,
    per_reviewer: &[(String, String, ParsedReviewVerdict)],
    locale: PromptLocale,
) -> WorkSelfMemoryDigest {
    let mut executor_agent_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };

    let mut items: Vec<String> = Vec::new();
    for (agent_id, name, parsed) in per_reviewer {
        push_unique(&mut executor_agent_ids, &mut seen, agent_id, 16);
        let verdict = parsed.verdict.as_deref().unwrap_or("uncertain");
        let summary = clean_short(&strip_self_directives(&parsed.summary), 220, code_marker);
        if summary.is_empty() {
            items.push(format!("{name} [{verdict}]"));
        } else {
            items.push(format!("{name} [{verdict}]: {summary}"));
        }
    }

    let prefix = match locale {
        PromptLocale::ZhCn => format!("复核「{}」：", take_chars(order.title.trim(), 40)),
        PromptLocale::EnUs => format!("Reviewed \"{}\": ", take_chars(order.title.trim(), 40)),
    };
    let raw = format!("{prefix}{}", items.join(" ; "));
    WorkSelfMemoryDigest {
        digest: take_chars(&raw, MAX_REVIEW_SELF_DIGEST_CHARS),
        executor_agent_ids,
    }
}

#[cfg(test)]
#[path = "memory_digest_tests.rs"]
mod tests;
