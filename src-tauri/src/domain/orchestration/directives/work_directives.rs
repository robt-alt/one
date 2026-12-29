use regex::Regex;
use std::sync::LazyLock;

use crate::domain::agent::parse_role_enum;
use crate::domain::work::planner::{sanitize_relative_subdir, DynamicSpawnSpec};
use crate::shared::text::{strip_code, take_chars};

pub(super) static READY_WORK_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[READY_WORK\s*(?:[:：]\s*([^\]]*))?\]\s*$").unwrap()
});
pub(super) static WORK_ORDER_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[WORK_ORDER\s*[:：]\s*(\{.*\})\s*\]\s*$").unwrap()
});
pub(super) static WORK_ORDER_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[ \t]*\[WORK_ORDER\s*[:：]\s*\{").unwrap()
});
pub(super) static WORK_REWORK_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[WORK_REWORK\s*[:：]\s*(\{.*\}|[^\]]+)\s*\]\s*$").unwrap()
});
pub(super) static WORK_REWORK_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[ \t]*\[WORK_REWORK\s*[:：]\s*\{").unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyWorkDirective {
    pub title: String,
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkSubtaskSpec {
    pub title: String,
    pub brief: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub assignee_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_subdir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_spec: Option<DynamicSpawnSpec>,
}

pub fn parse_subtask_spawn_spec(val: &serde_json::Value) -> Option<DynamicSpawnSpec> {
    let obj = val.as_object()?;
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if name.is_empty() {
        return None;
    }
    let role_key = obj
        .get("role_key")
        .and_then(|v| v.as_str())
        .map(parse_work_role_token)
        .unwrap_or_default();
    let specialty = obj
        .get("specialty")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let template_id = obj
        .get("template_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let extra_prompt = obj
        .get("extra_prompt")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let skills = obj
        .get("skills")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .take(8)
                .collect()
        })
        .unwrap_or_default();
    Some(DynamicSpawnSpec {
        name,
        role_key,
        specialty,
        template_id,
        extra_prompt,
        skills,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkOrderDirective {
    pub title: String,
    pub role: String,
    /// Explicit effect level requested by caller: `"read"` | `"additive"` | `"action"` | `"mutate"` | `""` (legacy infer).
    pub access_mode: String,
    pub brief: String,
    pub next_role: String,
    pub target_order_id: String,
    pub target_subdir: String,
    pub doc_ids: Vec<i64>,
    pub subtasks: Vec<WorkSubtaskSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkReworkDirective {
    pub order_id: String,
    pub feedback: String,
    pub target_unit_ids: Vec<String>,
}

/// Extract optional `[READY_WORK: Title | ROLES: research,execution,review]` directive from reply text.
pub fn extract_ready_work(text: &str) -> Option<ReadyWorkDirective> {
    let cleaned = strip_code(text);
    let caps = READY_WORK_LINE_RE.captures(&cleaned)?;
    let raw = caps.get(1).map(|m| m.as_str()).unwrap_or("").trim();
    let mut title = String::new();
    let mut roles = Vec::new();
    for seg in raw.split('|') {
        let s = seg.trim();
        if let Some(rest) = s
            .strip_prefix("ROLES:")
            .or_else(|| s.strip_prefix("roles:"))
        {
            for token in rest.split([',', '，', ' ']) {
                if let Some(rk) = parse_role_enum(token.trim()) {
                    if !roles.iter().any(|x| x == rk) {
                        roles.push(rk.to_string());
                    }
                }
            }
        } else if title.is_empty() && !s.is_empty() {
            title = take_chars(s, 42);
        }
    }
    Some(ReadyWorkDirective { title, roles })
}

fn parse_work_role_token(raw: &str) -> String {
    match parse_role_enum(raw.trim()) {
        Some(rk) if !matches!(rk, "coordination" | "companion") => rk.to_string(),
        _ => String::new(),
    }
}

/// Scan balanced-brace `[PREFIX: {...}]` blocks inside a plain-text segment (outside code fences).
/// Handles both single-line and pretty-printed multi-line JSON payloads safely on UTF-8 boundaries.
/// Returns `(block_start, block_end, json_payload)` byte spans in `segment`.
fn find_balanced_json_directive_spans(
    segment: &str,
    start_re: &Regex,
) -> Vec<(usize, usize, String)> {
    let mut spans = Vec::new();
    let mut search_from = 0usize;
    while search_from < segment.len() {
        let Some(m) = start_re.find(&segment[search_from..]) else {
            break;
        };
        let block_start = search_from + m.start();
        let brace_start = search_from + m.end() - 1;
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        let mut brace_end: Option<usize> = None;

        for (rel_idx, ch) in segment[brace_start..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        brace_end = Some(brace_start + rel_idx + 1);
                        break;
                    }
                }
                _ => {}
            }
        }

        let Some(json_end) = brace_end else {
            search_from = brace_start + 1;
            continue;
        };
        let after_json = &segment[json_end..];
        let mut close_offset = None;
        for (rel_idx, ch) in after_json.char_indices() {
            if ch.is_whitespace() {
                continue;
            }
            if ch == ']' {
                close_offset = Some(rel_idx + 1);
            }
            break;
        }
        let Some(close_rel) = close_offset else {
            search_from = json_end;
            continue;
        };
        let mut block_end = json_end + close_rel;
        let tail = &segment[block_end..];
        let trimmed_tail = tail.trim_start_matches([' ', '\t']);
        block_end += tail.len() - trimmed_tail.len();
        if segment[block_end..].starts_with("\r\n") {
            block_end += 2;
        } else if segment[block_end..].starts_with('\n') {
            block_end += 1;
        }
        spans.push((
            block_start,
            block_end,
            segment[brace_start..json_end].to_string(),
        ));
        search_from = block_end;
    }
    spans
}

pub(super) fn strip_balanced_json_directives(segment: &str) -> String {
    let mut all_spans = find_balanced_json_directive_spans(segment, &WORK_ORDER_START_RE);
    all_spans.extend(find_balanced_json_directive_spans(
        segment,
        &WORK_REWORK_START_RE,
    ));
    if all_spans.is_empty() {
        return segment.to_string();
    }
    all_spans.sort_by_key(|(s, _, _)| *s);
    let mut out = String::with_capacity(segment.len());
    let mut cursor = 0usize;
    for (s, e, _) in all_spans {
        if s < cursor {
            continue;
        }
        out.push_str(&segment[cursor..s]);
        cursor = e;
    }
    out.push_str(&segment[cursor..]);
    out
}

/// Extract optional `[WORK_ORDER: {"title":...,"role":...,"next_role":...,"subtasks":[...]}]` directive
/// emitted by a strong-model Parent Agent to launch a single-stage scoped WorkOrder.
/// Supports both single-line and multi-line pretty-printed JSON payloads.
pub fn extract_work_order(text: &str) -> Option<WorkOrderDirective> {
    let cleaned = strip_code(text);
    let json_raw = find_balanced_json_directive_spans(&cleaned, &WORK_ORDER_START_RE)
        .into_iter()
        .map(|(_, _, payload)| payload)
        .next_back()
        .or_else(|| {
            WORK_ORDER_LINE_RE
                .captures_iter(&cleaned)
                .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
                .last()
        })?;
    let val: serde_json::Value = serde_json::from_str(&json_raw).ok()?;
    let obj = val.as_object()?;
    let title = obj
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| take_chars(s.trim(), 48))
        .unwrap_or_default();
    let role = obj
        .get("role")
        .and_then(|v| v.as_str())
        .map(parse_work_role_token)
        .unwrap_or_default();
    let access_mode = obj
        .get("access_mode")
        .or_else(|| obj.get("mode"))
        .and_then(|v| v.as_str())
        .and_then(crate::domain::work::EffectLevel::parse_opt)
        .map(|lvl| lvl.as_str().to_string())
        .unwrap_or_default();
    let brief = obj
        .get("brief")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let next_role = obj
        .get("next_role")
        .and_then(|v| v.as_str())
        .map(parse_work_role_token)
        .unwrap_or_default();
    let target_order_id = obj
        .get("target_order_id")
        .or_else(|| obj.get("review_order_id"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let target_subdir = obj
        .get("target_subdir")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let mut doc_ids = Vec::new();
    if let Some(arr) = obj
        .get("doc_ids")
        .or_else(|| obj.get("source_doc_ids"))
        .and_then(|v| v.as_array())
    {
        for item in arr.iter().take(8) {
            let parsed_id = item.as_i64().or_else(|| {
                item.as_str().and_then(|s| {
                    s.trim()
                        .trim_start_matches('#')
                        .parse::<i64>()
                        .ok()
                })
            });
            if let Some(did) = parsed_id {
                if did > 0 && !doc_ids.contains(&did) {
                    doc_ids.push(did);
                }
            }
        }
    }

    let mut subtasks = Vec::new();
    if let Some(arr) = obj.get("subtasks").and_then(|v| v.as_array()) {
        for item in arr.iter().take(6) {
            if let Some(sub_obj) = item.as_object() {
                let st_title = sub_obj
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| take_chars(s.trim(), 48))
                    .unwrap_or_default();
                let st_brief = sub_obj
                    .get("brief")
                    .or_else(|| sub_obj.get("scope"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let st_assignee = sub_obj
                    .get("assignee_id")
                    .or_else(|| sub_obj.get("agent_id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let st_subdir = sub_obj
                    .get("target_subdir")
                    .and_then(|v| v.as_str())
                    .map(sanitize_relative_subdir)
                    .unwrap_or_default();
                let st_spawn = sub_obj
                    .get("spawn_spec")
                    .and_then(parse_subtask_spawn_spec);
                if !st_title.is_empty() || !st_brief.is_empty() {
                    subtasks.push(WorkSubtaskSpec {
                        title: if st_title.is_empty() {
                            take_chars(&st_brief, 36)
                        } else {
                            st_title
                        },
                        brief: st_brief,
                        assignee_id: st_assignee,
                        target_subdir: st_subdir,
                        spawn_spec: st_spawn,
                    });
                }
            } else if let Some(s) = item.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    subtasks.push(WorkSubtaskSpec {
                        title: take_chars(t, 36),
                        brief: t.to_string(),
                        ..Default::default()
                    });
                }
            }
        }
    }

    Some(WorkOrderDirective {
        title,
        role,
        access_mode,
        brief,
        next_role,
        target_order_id,
        target_subdir,
        doc_ids,
        subtasks,
    })
}

/// Extract optional `[WORK_REWORK: {"order_id":"wo_...","feedback":"..."}]` directive
/// emitted by a Parent Agent to continue fixing an existing sandbox WorkOrder after review feedback.
/// Supports single-line, multi-line pretty-printed JSON, and legacy `wo_id | feedback` syntax.
pub fn extract_work_rework(text: &str) -> Option<WorkReworkDirective> {
    let cleaned = strip_code(text);
    let raw = find_balanced_json_directive_spans(&cleaned, &WORK_REWORK_START_RE)
        .into_iter()
        .map(|(_, _, payload)| payload)
        .next_back()
        .or_else(|| {
            WORK_REWORK_LINE_RE
                .captures_iter(&cleaned)
                .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
                .last()
        })?;
    if raw.starts_with('{') {
        let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let obj = val.as_object()?;
        let order_id = obj
            .get("order_id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let feedback = obj
            .get("feedback")
            .or_else(|| obj.get("reason"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let target_unit_ids = obj
            .get("target_unit_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if order_id.is_empty() && feedback.is_empty() {
            return None;
        }
        return Some(WorkReworkDirective {
            order_id,
            feedback,
            target_unit_ids,
        });
    }
    let (oid_part, fb_part) = raw
        .split_once('|')
        .or_else(|| raw.split_once('｜'))
        .unwrap_or((raw.as_str(), ""));
    let order_id = oid_part.trim().to_string();
    let feedback = fb_part.trim().to_string();
    if order_id.is_empty() {
        return None;
    }
    Some(WorkReworkDirective {
        order_id,
        feedback,
        target_unit_ids: Vec::new(),
    })
}
