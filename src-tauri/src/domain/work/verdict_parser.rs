use serde_json::Value;

use crate::domain::agent::parse_role_enum;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedReviewVerdict {
    /// `Some("approved")` | `Some("changes_requested")` | `Some("blocked_upstream")` | `None` (uncertain -> fail-safe human gate)
    pub verdict: Option<String>,
    pub target_unit_ids: Vec<String>,
    /// Optional canonical upstream role key responsible for resolving a `blocked_upstream` prerequisite.
    pub blocker_role: String,
    pub summary: String,
}

fn normalize_verdict_token(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "approved" | "approve" | "pass" | "passed" | "lgtm" | "通过" => Some("approved"),
        "changes_requested" | "change_requested" | "reject" | "rejected" | "rework" | "打回"
        | "需修改" | "驳回" => Some("changes_requested"),
        "blocked_upstream" | "upstream_blocked" | "blocked_env" | "blocked" | "上游阻塞"
        | "环境阻塞" => Some("blocked_upstream"),
        _ => None,
    }
}

fn filter_valid_targets(raw: Vec<String>, valid_unit_ids: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if valid_unit_ids.iter().any(|v| v == trimmed) && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn extract_fenced_json_block(text: &str) -> Option<Value> {
    for marker in ["```one-verdict", "```json"] {
        if let Some(start) = text.rfind(marker) {
            let after = &text[start + marker.len()..];
            if let Some(end) = after.find("```") {
                let body = after[..end].trim();
                if let Ok(val) = serde_json::from_str::<Value>(body) {
                    if val.is_object() {
                        return Some(val);
                    }
                }
            }
        }
    }
    // Also try pure JSON response directly (e.g. from native `--json-schema` / GBNF).
    let trimmed = text.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if val.is_object() {
                return Some(val);
            }
        }
    }
    None
}

/// Zero-dependency Level-2 deterministic verdict parser.
/// Extracts structured review verdict from native JSON, fenced blocks, or `[VERDICT: ...]` markers.
/// Returns `verdict: None` on ambiguity so the FSM safely pauses at a human gate (fail-safe).
pub fn parse_review_verdict(raw_reply: &str, valid_unit_ids: &[String]) -> ParsedReviewVerdict {
    if let Some(obj) = extract_fenced_json_block(raw_reply) {
        let verdict = obj
            .get("verdict")
            .or_else(|| obj.get("status"))
            .and_then(|v| v.as_str())
            .and_then(normalize_verdict_token)
            .map(str::to_string);
        let targets = obj
            .get("target_unit_ids")
            .or_else(|| obj.get("targets"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let blocker_role = obj
            .get("blocker_role")
            .or_else(|| obj.get("upstream_role"))
            .and_then(|v| v.as_str())
            .and_then(parse_role_enum)
            .unwrap_or("")
            .to_string();
        let summary = obj
            .get("summary")
            .or_else(|| obj.get("reason"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_summary(raw_reply));
        if verdict.is_some() {
            return ParsedReviewVerdict {
                verdict,
                target_unit_ids: filter_valid_targets(targets, valid_unit_ids),
                blocker_role,
                summary,
            };
        }
    }

    // Parse explicit directive tags such as `[VERDICT: APPROVED]`,
    // `[VERDICT: CHANGES_REQUESTED | TARGETS: wu_1, wu_2]`, or
    // `[VERDICT: BLOCKED_UPSTREAM | ROLE: execution]`.
    for line in raw_reply.lines().rev() {
        let trimmed = line.trim();
        let inner = trimmed
            .strip_prefix("[VERDICT:")
            .and_then(|s| s.strip_suffix(']'))
            .or_else(|| {
                trimmed
                    .strip_prefix("【结论:")
                    .or_else(|| trimmed.strip_prefix("【结论："))
                    .and_then(|s| s.strip_suffix('】'))
            });
        if let Some(body) = inner {
            let mut parts = body.split('|');
            let first = parts.next().unwrap_or("").trim();
            if let Some(v) = normalize_verdict_token(first) {
                let mut targets = Vec::new();
                let mut blocker_role = String::new();
                for extra in parts {
                    let e = extra.trim();
                    if let Some(rest) = e
                        .strip_prefix("TARGETS:")
                        .or_else(|| e.strip_prefix("targets:"))
                        .or_else(|| e.strip_prefix("目标:"))
                        .or_else(|| e.strip_prefix("目标："))
                    {
                        targets.extend(rest.split([',', '，', ' ']).map(|s| s.trim().to_string()));
                    } else if let Some(rest) = e
                        .strip_prefix("ROLE:")
                        .or_else(|| e.strip_prefix("role:"))
                        .or_else(|| e.strip_prefix("BLOCKER_ROLE:"))
                        .or_else(|| e.strip_prefix("blocker_role:"))
                        .or_else(|| e.strip_prefix("上游角色:"))
                        .or_else(|| e.strip_prefix("上游角色："))
                    {
                        if let Some(role) = parse_role_enum(rest.trim()) {
                            blocker_role = role.to_string();
                        }
                    }
                }
                return ParsedReviewVerdict {
                    verdict: Some(v.to_string()),
                    target_unit_ids: filter_valid_targets(targets, valid_unit_ids),
                    blocker_role,
                    summary: fallback_summary(raw_reply),
                };
            }
        }
    }

    ParsedReviewVerdict {
        verdict: None,
        target_unit_ids: Vec::new(),
        blocker_role: String::new(),
        summary: fallback_summary(raw_reply),
    }
}

/// Aggregate parallel reviewer verdicts using fail-safe orthogonal precedence:
/// - Any `blocked_upstream` wins first (cannot fix/verify downstream until prerequisite is fixed),
///   preserving all reviewer notes and the first declared `blocker_role`;
/// - Otherwise any `changes_requested` vetoes the stage and merges all requested target unit IDs;
/// - Otherwise any uncertain (`None`) verdict pauses at a human gate;
/// - Only unanimous `approved` advances automatically.
pub fn aggregate_review_verdicts(
    per_reviewer: &[(String, ParsedReviewVerdict)],
) -> ParsedReviewVerdict {
    if per_reviewer.is_empty() {
        return ParsedReviewVerdict {
            verdict: None,
            target_unit_ids: Vec::new(),
            blocker_role: String::new(),
            summary: String::new(),
        };
    }
    if per_reviewer.len() == 1 {
        return per_reviewer[0].1.clone();
    }

    let mut any_blocked_upstream = false;
    let mut blocker_role = String::new();
    let mut any_rejected = false;
    let mut any_uncertain = false;
    let mut merged_targets: Vec<String> = Vec::new();
    let mut blocked_notes: Vec<String> = Vec::new();
    let mut rejected_notes: Vec<String> = Vec::new();
    let mut other_notes: Vec<String> = Vec::new();

    for (name, item) in per_reviewer {
        let label = if name.trim().is_empty() { "Reviewer" } else { name.trim() };
        let note = if item.summary.trim().is_empty() {
            format!("[{label}] {}", item.verdict.as_deref().unwrap_or("uncertain"))
        } else {
            format!("[{label}] {}", item.summary.trim())
        };
        match item.verdict.as_deref() {
            Some("blocked_upstream") => {
                any_blocked_upstream = true;
                if blocker_role.is_empty() && !item.blocker_role.trim().is_empty() {
                    blocker_role = item.blocker_role.trim().to_string();
                }
                blocked_notes.push(note);
            }
            Some("changes_requested") => {
                any_rejected = true;
                for tid in &item.target_unit_ids {
                    if !merged_targets.contains(tid) {
                        merged_targets.push(tid.clone());
                    }
                }
                rejected_notes.push(note);
            }
            Some("approved") => {
                other_notes.push(note);
            }
            _ => {
                any_uncertain = true;
                other_notes.push(note);
            }
        }
    }

    let verdict = if any_blocked_upstream {
        Some("blocked_upstream".to_string())
    } else if any_rejected {
        Some("changes_requested".to_string())
    } else if any_uncertain {
        None
    } else {
        Some("approved".to_string())
    };
    let mut all_notes = blocked_notes;
    all_notes.extend(rejected_notes);
    all_notes.extend(other_notes);

    ParsedReviewVerdict {
        verdict,
        target_unit_ids: if !any_blocked_upstream && any_rejected {
            merged_targets
        } else {
            Vec::new()
        },
        blocker_role: if any_blocked_upstream {
            blocker_role
        } else {
            String::new()
        },
        summary: all_notes.join("\n"),
    }
}

fn fallback_summary(raw: &str) -> String {
    // Preserve multi-line Markdown review feedback (up to 2,400 chars) so downstream rework
    // agents receive listed defects intact. When oversized, prefer the tail (where conclusions
    // live) snapped to a clean line boundary rather than keeping early narration at the head.
    let cleaned: String = raw
        .lines()
        .map(str::trim_end)
        .filter(|l| {
            let t = l.trim();
            !t.starts_with("[VERDICT:")
                && !t.starts_with("【结论:")
                && !t.starts_with("【结论：")
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    let total = cleaned.chars().count();
    if total <= 2400 {
        cleaned
    } else {
        let skip = total - 2398;
        let tail_start = cleaned
            .char_indices()
            .nth(skip)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let tail = &cleaned[tail_start..];
        let aligned = tail
            .find('\n')
            .filter(|&nl| nl < 200)
            .map(|nl| tail[nl + 1..].trim_start())
            .unwrap_or(tail.trim_start());
        format!("…\n{aligned}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blocked_upstream_from_tag_and_json_and_prioritizes_over_approval() {
        let valid = vec!["wu_1".to_string()];
        let from_tag = parse_review_verdict(
            "Upstream local service port is not listening; unit code itself is clean.\n[VERDICT: BLOCKED_UPSTREAM | ROLE: execution]",
            &valid,
        );
        assert_eq!(from_tag.verdict.as_deref(), Some("blocked_upstream"));
        assert_eq!(from_tag.blocker_role, "execution");
        assert!(from_tag.target_unit_ids.is_empty());

        let from_json = parse_review_verdict(
            r#"```json
{"verdict":"blocked_upstream","blocker_role":"execution","summary":"Dependency service unreachable"}
```"#,
            &valid,
        );
        assert_eq!(from_json.verdict.as_deref(), Some("blocked_upstream"));
        assert_eq!(from_json.blocker_role, "execution");
        assert_eq!(from_json.summary, "Dependency service unreachable");

        let agg = aggregate_review_verdicts(&[
            ("Reviewer A".to_string(), from_json),
            (
                "Reviewer B".to_string(),
                ParsedReviewVerdict {
                    verdict: Some("approved".to_string()),
                    target_unit_ids: vec![],
                    blocker_role: String::new(),
                    summary: "Static code looks fine".to_string(),
                },
            ),
        ]);
        assert_eq!(agg.verdict.as_deref(), Some("blocked_upstream"));
        assert_eq!(agg.blocker_role, "execution");
        assert!(agg.summary.contains("[Reviewer A]"));
        assert!(agg.summary.contains("[Reviewer B]"));
    }
}
