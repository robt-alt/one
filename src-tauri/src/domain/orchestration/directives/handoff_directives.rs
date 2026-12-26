use regex::Regex;
use std::sync::LazyLock;

use crate::shared::text::strip_code;

use super::NUMBER_RE;

/// Structured fallback handoff directive for non-MCP providers:
/// `[HANDOFF: to=@ag_3|task=Review auth boundaries|provided=Spec v1;Error table|docs=#1]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffCardDirective {
    pub to_raw: Vec<String>,
    pub task: String,
    pub provided: Vec<String>,
    pub room_doc_ids: Vec<i64>,
}

pub(super) static HANDOFF_CARD_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[HANDOFF\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});

fn split_list_items(raw: &str, max_items: usize) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([';', '；', '、']) {
        let cleaned = part.trim().trim_start_matches(['-', '*', '·', ' ']).trim();
        if !cleaned.is_empty() && !out.iter().any(|x| x == cleaned) {
            out.push(cleaned.to_string());
            if out.len() >= max_items {
                break;
            }
        }
    }
    out
}

fn split_targets(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', '，', '、', ';', '；', ' ']) {
        let cleaned = part.trim().trim_start_matches('@').trim();
        if !cleaned.is_empty() && !out.iter().any(|x| x == cleaned) {
            out.push(cleaned.to_string());
            if out.len() >= 3 {
                break;
            }
        }
    }
    out
}

/// Extract the last canonical `[HANDOFF: to=...|task=...|provided=...|docs=...]` directive
/// outside Markdown code blocks.
pub fn extract_handoff_card_directive(text: &str) -> Option<HandoffCardDirective> {
    let cleaned = strip_code(text);
    let mut found: Option<HandoffCardDirective> = None;

    for caps in HANDOFF_CARD_LINE_RE.captures_iter(&cleaned) {
        let body = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let mut to_raw: Vec<String> = Vec::new();
        let mut task = String::new();
        let mut provided: Vec<String> = Vec::new();
        let mut room_doc_ids: Vec<i64> = Vec::new();

        for seg in body.split(['|', '｜']) {
            let trimmed = seg.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=').or_else(|| trimmed.split_once('＝')) {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                if val.is_empty() {
                    continue;
                }
                match key.as_str() {
                    "to" | "targets" => {
                        for t in split_targets(val) {
                            if !to_raw.contains(&t) {
                                to_raw.push(t);
                            }
                        }
                    }
                    "task" => {
                        task = val.to_string();
                    }
                    "provided" => {
                        for item in split_list_items(val, 4) {
                            if !provided.contains(&item) {
                                provided.push(item);
                            }
                        }
                    }
                    "doc" | "docs" | "room_doc_ids" => {
                        for m in NUMBER_RE.find_iter(val) {
                            if let Ok(n) = m.as_str().parse::<i64>() {
                                if n > 0 && !room_doc_ids.contains(&n) && room_doc_ids.len() < 4 {
                                    room_doc_ids.push(n);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if !to_raw.is_empty() && !task.is_empty() {
            found = Some(HandoffCardDirective {
                to_raw,
                task,
                provided,
                room_doc_ids,
            });
        }
    }

    found
}

/// Extract trailing task note after `HANDOFF: @ag_x` / `NEXT: @ag_x` on a legacy handoff line, if any.
pub fn extract_legacy_handoff_note(text: &str) -> String {
    let cleaned = strip_code(text);
    for caps in super::HANDOFF_LINE_RE.captures_iter(&cleaned) {
        let body = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let rest = body
            .split_whitespace()
            .skip_while(|tok| tok.starts_with('@'))
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = rest.trim_start_matches([':', '：', '-', '—', ',', '，', ' ']).trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}
