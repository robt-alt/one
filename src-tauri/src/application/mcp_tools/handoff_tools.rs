use serde_json::{json, Map, Value};

use crate::domain::agent::normalize_role_key;
use crate::domain::handoff::{HandoffCard, HandoffDocRef};
use crate::domain::room::RoomMember;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::infra::sqlite::{room_doc_repo::RoomDocRepo, room_repo::RoomRepo, Database};
use crate::shared::text::take_chars;

const MAX_HANDOFF_TARGETS: usize = 3;
const MAX_HANDOFF_PROVIDED_ITEMS: usize = 4;
const MAX_MERGED_HANDOFF_PROVIDED_ITEMS: usize = 6;
const MAX_HANDOFF_DOCS: usize = 4;
const MAX_MERGED_HANDOFF_DOCS: usize = 6;

/// Lightweight structured task handoff tool (`handoff_to_member`).
/// Validates targets strictly against members of `scope.room_id`, auto-links room documents
/// created/updated during the current turn, and records `effects.handoff_card` so the next
/// teammate receives the card + auto-loaded room doc(s) alongside chat context.
pub struct HandoffToolGroup {
    db: Database,
}

impl HandoffToolGroup {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn handle_handoff_to_member(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if scope.room_id.trim().is_empty() || !scope.is_group_chat {
            return Err("Handoff cards are only available in group chats.".to_string());
        }
        let room = RoomRepo::new(self.db.clone())
            .get(&scope.room_id)
            .map_err(|e| format!("Failed to load room: {}", e.detail))?
            .ok_or_else(|| "Current room not found.".to_string())?;
        if room.is_dissolved() {
            return Err("Cannot hand off in a dissolved room.".to_string());
        }

        let raw_targets = extract_string_list(args, "to_members", "to_member", MAX_HANDOFF_TARGETS);
        if raw_targets.is_empty() {
            return Err(
                "Provide `to_members` (array of 1-3 teammate names in this group).".to_string(),
            );
        }

        let task = take_chars(
            args.get("task")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim(),
            160,
        );
        if task.is_empty() {
            return Err("Provide a concise non-empty `task` describing what the receiver should do next.".to_string());
        }

        let provided: Vec<String> =
            extract_string_list(args, "provided", "provided_item", MAX_HANDOFF_PROVIDED_ITEMS)
                .into_iter()
                .map(|s| take_chars(&s, 100))
                .collect();

        let (to_agent_ids, to_names) =
            resolve_room_handoff_targets(&raw_targets, &room.members, &scope.agent_id, &room.admin_agent_id);
        if to_agent_ids.is_empty() {
            let valid_names: Vec<String> = room
                .members
                .iter()
                .filter(|m| {
                    m.agent.id != scope.agent_id
                        && (room.admin_agent_id.trim().is_empty()
                            || m.agent.id != room.admin_agent_id)
                        && !room.is_shadowed_non_lead_in_main_group(&m.agent.id)
                })
                .map(|m| format!("{} ({})", m.agent.id, m.effective_name()))
                .collect();
            return Err(format!(
                "None of `to_members` ({}) matched an eligible main-group teammate. Eligible handoff targets: {}",
                raw_targets.join(", "),
                valid_names.join(", ")
            ));
        }

        // Main-group Role Lead guardrail: agents may NOT wake shadowed non-lead members via
        // main-group handoffs (only the human user's explicit `@` or a Role Huddle may wake them).
        if !room.is_huddle() {
            let caller = room.members.iter().find(|m| m.agent.id == scope.agent_id);
            let caller_role = caller.map(|m| normalize_role_key(&m.agent.title));
            let caller_is_lead = caller.map(|m| m.is_role_lead).unwrap_or(false);
            let mut blocked_reasons: Vec<String> = Vec::new();
            for tid in &to_agent_ids {
                if !room.is_shadowed_non_lead_in_main_group(tid) {
                    continue;
                }
                let Some(target) = room.members.iter().find(|m| m.agent.id == *tid) else {
                    continue;
                };
                let target_role = normalize_role_key(&target.agent.title);
                let target_label = format!("@{} ({})", target.agent.id, target.effective_name());
                if caller_role == Some(target_role) && caller_is_lead {
                    blocked_reasons.push(format!(
                        "{target_label} is your same-role non-lead teammate—use `open_role_huddle` to collaborate privately instead of handing off in the main group"
                    ));
                } else if let Some(lead) = room.role_lead_for(target_role) {
                    blocked_reasons.push(format!(
                        "{target_label} is a non-lead member—hand off to Role Lead @{} ({}) instead",
                        lead.agent.id,
                        lead.effective_name()
                    ));
                } else {
                    blocked_reasons.push(format!(
                        "{target_label} is a non-lead member and cannot be woken via main-group handoff"
                    ));
                }
            }
            if !blocked_reasons.is_empty() {
                let valid_leads: Vec<String> = room
                    .members
                    .iter()
                    .filter(|m| {
                        m.agent.id != scope.agent_id
                            && (room.admin_agent_id.trim().is_empty()
                                || m.agent.id != room.admin_agent_id)
                            && !room.is_shadowed_non_lead_in_main_group(&m.agent.id)
                    })
                    .map(|m| format!("{} ({})", m.agent.id, m.effective_name()))
                    .collect();
                return Err(format!(
                    "Only Role Leads speak proactively in the main group. Blocked target(s): {}. Eligible main-group handoff targets: {}.",
                    blocked_reasons.join("; "),
                    valid_leads.join(", ")
                ));
            }
        }

        let explicit_doc_ids =
            extract_positive_ids(args, "room_doc_ids", "room_doc_id", MAX_HANDOFF_DOCS);
        let rdoc_repo = RoomDocRepo::new(self.db.clone());
        let mut room_docs: Vec<HandoffDocRef> = Vec::new();
        for did in explicit_doc_ids {
            if let Ok(Some(doc)) = rdoc_repo.get_in_room(&scope.room_id, did) {
                if !room_docs.iter().any(|d| d.id == doc.id) {
                    room_docs.push(HandoffDocRef {
                        id: doc.id,
                        title: doc.title,
                        version: doc.version,
                    });
                }
            }
        }
        // Auto-link any room docs written/revised earlier in this same turn.
        for wd in &effects.written_room_docs {
            if room_docs.len() >= MAX_HANDOFF_DOCS {
                break;
            }
            if !room_docs.iter().any(|d| d.id == wd.id) {
                room_docs.push(HandoffDocRef {
                    id: wd.id,
                    title: wd.title.clone(),
                    version: wd.version,
                });
            }
        }

        let card = HandoffCard {
            to_agent_ids,
            to_names,
            task,
            provided,
            room_docs,
        };
        let was_merged = if let Some(existing) = effects.handoff_card.as_mut() {
            existing.merge(
                card,
                MAX_HANDOFF_TARGETS,
                MAX_MERGED_HANDOFF_PROVIDED_ITEMS,
                MAX_MERGED_HANDOFF_DOCS,
            )?;
            true
        } else {
            effects.handoff_card = Some(card);
            false
        };

        let active_card = effects
            .handoff_card
            .as_ref()
            .expect("handoff card was just stored");

        tracing::info!(
            "[mcp:handoff_to_member] room={} from={} merged={} to={:?} docs={} task=\"{}\"",
            scope.room_id,
            scope.agent_id,
            was_merged,
            active_card.to_names,
            active_card.room_docs.len(),
            active_card.task
        );

        let targets_str = active_card
            .to_names
            .iter()
            .map(|n| format!("@{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        let docs_note = if active_card.room_docs.is_empty() {
            String::new()
        } else {
            let ids = active_card
                .room_docs
                .iter()
                .map(|d| format!("#{} v{}", d.id, d.version))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" Auto-linked room doc(s): {ids} (their latest content will be delivered automatically with the card).")
        };
        let verb = if was_merged {
            "Merged into this turn's Handoff Card (now targeting"
        } else {
            "Prepared Handoff Card for"
        };
        let close = if was_merged { ")" } else { "" };
        Ok(format!(
            "{verb} {targets_str}{close} (task: \"{}\").{docs_note} You do NOT need to write a separate `交接: @...` line; finish with a concise reply.",
            active_card.task
        ))
    }
}

impl PlatformToolGroup for HandoffToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        if !scope.allow_handoff || !scope.is_group_chat || scope.room_id.trim().is_empty() {
            return Vec::new();
        }
        vec![McpToolSpec {
            name: "handoff_to_member",
            description: "Formally hand off the next step to 1-3 Role Leads in this main group chat with a lightweight Task Card (what to do + what you provided + auto-linked room docs). Main-group handoffs may target Role Leads only—never hand off to non-lead teammates (use `open_role_huddle` for same-role collaboration or hand off to another role's Lead). ONLY call when your deliverable/proposal is ready and NO blocking user confirmation is missing (never combine with NEED_HUMAN).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "to_members": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Member key(s) (e.g. \"ag_1\", preferred so non-Chinese replies never lose target matching) or display name(s) of 1-3 eligible Role Leads in this group to hand off to (non-lead teammates are huddle-only and rejected here)."
                    },
                    "task": {
                        "type": "string",
                        "description": "One concise sentence stating what the receiving teammate should do next (<= 160 chars)."
                    },
                    "provided": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional 1-4 concise bullet items summarizing what conclusions/artifacts you provided."
                    },
                    "room_doc_ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Optional room document IDs to attach (any docs written in this turn are auto-linked)."
                    }
                },
                "required": ["to_members", "task"]
            }),
            annotations: McpToolAnnotations::PLATFORM_ACTION,
        }]
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "handoff_to_member" => Some(self.handle_handoff_to_member(args, scope, effects)),
            _ => None,
        }
    }
}

/// Resolve raw teammate keys (`ag_1`, `@ag_1`, `<@ag_1>`) or display names against current room
/// members (exact key match first, then exact display/raw/nickname match, then unique contains),
/// strictly excluding the sender (`exclude_agent_id`) and Group Admin.
pub fn resolve_room_handoff_targets(
    raw_names: &[String],
    members: &[RoomMember],
    exclude_agent_id: &str,
    admin_agent_id: &str,
) -> (Vec<String>, Vec<String>) {
    let eligible: Vec<&RoomMember> = members
        .iter()
        .filter(|m| {
            m.agent.id != exclude_agent_id
                && (admin_agent_id.trim().is_empty() || m.agent.id != admin_agent_id)
        })
        .collect();

    let mut ids = Vec::new();
    let mut names = Vec::new();

    for raw in raw_names {
        let q = raw
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim()
            .trim_start_matches('@')
            .trim();
        if q.is_empty() {
            continue;
        }
        let leading_key = q
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | '（' | ')' | '）' | ':' | '：'))
            .next()
            .unwrap_or("")
            .trim();
        let q_low = q.to_ascii_lowercase();
        let exact = eligible
            .iter()
            .find(|m| {
                m.agent.id.eq_ignore_ascii_case(q)
                    || (!leading_key.is_empty() && m.agent.id.eq_ignore_ascii_case(leading_key))
            })
            .or_else(|| {
                eligible.iter().find(|m| {
                    m.effective_name().eq_ignore_ascii_case(q)
                        || m.agent.name.eq_ignore_ascii_case(q)
                        || (!m.room_nickname.trim().is_empty()
                            && m.room_nickname.trim().eq_ignore_ascii_case(q))
                })
            });
        let matched = exact.copied().or_else(|| {
            let partial: Vec<&RoomMember> = eligible
                .iter()
                .copied()
                .filter(|m| {
                    m.effective_name().to_ascii_lowercase().contains(&q_low)
                        || m.agent.name.to_ascii_lowercase().contains(&q_low)
                })
                .collect();
            if partial.len() == 1 {
                Some(partial[0])
            } else {
                None
            }
        });
        if let Some(m) = matched {
            if !ids.contains(&m.agent.id) {
                ids.push(m.agent.id.clone());
                names.push(m.effective_name().to_string());
                if ids.len() >= MAX_HANDOFF_TARGETS {
                    break;
                }
            }
        }
    }
    (ids, names)
}

fn extract_string_list(
    args: &Map<String, Value>,
    array_key: &str,
    single_key: &str,
    max_items: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = args.get(array_key).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                    if out.len() >= max_items {
                        break;
                    }
                }
            }
        }
    }
    if out.is_empty() {
        if let Some(s) = args
            .get(single_key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(s.to_string());
        }
    }
    out
}

fn extract_positive_ids(
    args: &Map<String, Value>,
    array_key: &str,
    single_key: &str,
    max_items: usize,
) -> Vec<i64> {
    let mut ids = Vec::new();
    if let Some(arr) = args.get(array_key).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.as_i64().filter(|&n| n > 0) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
                if ids.len() >= max_items {
                    break;
                }
            }
        }
    }
    if ids.is_empty() {
        if let Some(id) = args
            .get(single_key)
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
        {
            ids.push(id);
        }
    }
    ids
}

#[cfg(test)]
#[path = "handoff_tools_tests.rs"]
mod tests;
