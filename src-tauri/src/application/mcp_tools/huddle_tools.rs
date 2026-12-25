use serde_json::{json, Map, Value};

use crate::domain::agent::normalize_role_key;
use crate::infra::mcp::{
    McpHuddleOpenRequest, McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope,
    PlatformToolGroup,
};
use crate::infra::sqlite::{room_repo::RoomRepo, Database};

/// Upper-layer One platform tools for autonomous same-role Huddle coordination:
/// - `open_role_huddle`: exposed ONLY to a main-group Role Lead who has >=1 same-role teammate
///   and no active huddle for that role in this main group.
/// - `conclude_role_huddle`: exposed ONLY to the Role Lead inside an active Role Huddle.
pub struct HuddleToolGroup {
    db: Database,
}

impl HuddleToolGroup {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn handle_open_role_huddle(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if effects.opened_huddle.is_some() {
            return Err("A role huddle request was already submitted in this turn.".to_string());
        }
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let brief = args
            .get("brief")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if title.is_empty() {
            return Err("`title` is required and cannot be empty.".to_string());
        }
        if brief.is_empty() {
            return Err("`brief` is required and cannot be empty.".to_string());
        }

        let room_repo = RoomRepo::new(self.db.clone());
        let room = room_repo
            .get(&scope.room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Current room not found.".to_string())?;
        if room.is_dissolved() {
            return Err("Current room is dissolved and read-only.".to_string());
        }
        if room.is_huddle() {
            return Err("Nested huddles are not allowed inside an existing huddle.".to_string());
        }
        let me = room
            .members
            .iter()
            .find(|m| m.agent.id == scope.agent_id)
            .ok_or_else(|| "Caller is not a member of the current room.".to_string())?;
        if !me.is_role_lead {
            return Err("Only the designated Role Lead can open a role huddle.".to_string());
        }
        let peers = room.same_role_peers_for(&scope.agent_id);
        if peers.is_empty() {
            return Err("No other same-role teammates exist in this room.".to_string());
        }
        let role_key = normalize_role_key(&me.agent.title);
        if let Ok(Some(existing)) = room_repo.find_active_huddle_for_role(&room.id, role_key) {
            return Err(format!(
                "An active huddle for this role already exists («{}»). Please conclude or wait for it first.",
                existing.name
            ));
        }

        let member_names: Vec<String> = args
            .get("member_names")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();

        let room_doc_ids: Vec<i64> = args
            .get("room_doc_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                let mut out = Vec::new();
                for item in arr {
                    let parsed = item
                        .as_i64()
                        .or_else(|| item.as_str().and_then(|s| s.trim().trim_start_matches('#').parse::<i64>().ok()));
                    if let Some(id) = parsed.filter(|&n| n > 0) {
                        if !out.contains(&id) && out.len() < 8 {
                            out.push(id);
                        }
                    }
                }
                out
            })
            .unwrap_or_default();

        let journal_ids: Vec<String> = args
            .get("journal_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                let mut out = Vec::new();
                for item in arr {
                    if let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if !out.iter().any(|x| x == id) && out.len() < 6 {
                            out.push(id.to_string());
                        }
                    }
                }
                out
            })
            .unwrap_or_default();

        let message_ranges: Vec<(i64, i64)> = args
            .get("message_ranges")
            .and_then(|v| v.as_array())
            .map(|arr| {
                let mut out = Vec::new();
                for item in arr {
                    let pair = if let Some(obj) = item.as_object() {
                        let start = obj
                            .get("start_msg_id")
                            .and_then(|v| v.as_i64())
                            .filter(|&n| n > 0);
                        let end = obj
                            .get("end_msg_id")
                            .and_then(|v| v.as_i64())
                            .filter(|&n| n > 0)
                            .or(start);
                        start.zip(end)
                    } else if let Some(pair_arr) = item.as_array() {
                        let start = pair_arr.first().and_then(|v| v.as_i64()).filter(|&n| n > 0);
                        let end = pair_arr
                            .get(1)
                            .and_then(|v| v.as_i64())
                            .filter(|&n| n > 0)
                            .or(start);
                        start.zip(end)
                    } else {
                        None
                    };
                    if let Some((a, b)) = pair {
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        let capped_hi = hi.min(lo.saturating_add(39));
                        if !out.contains(&(lo, capped_hi)) && out.len() < 4 {
                            out.push((lo, capped_hi));
                        }
                    }
                }
                out
            })
            .unwrap_or_default();

        effects.opened_huddle = Some(McpHuddleOpenRequest {
            title: title.to_string(),
            brief: brief.to_string(),
            member_names,
            room_doc_ids,
            journal_ids,
            message_ranges,
        });
        Ok(format!(
            "Accepted role huddle request «{title}». IMPORTANT: STOP calling any further tools (including sub-agents or web searches) and end your turn IMMEDIATELY with a 1-2 line notice to the main group—One cannot launch the huddle and dispatch your teammates until your current turn finishes. Do not pre-emptively conclude."
        ))
    }

    fn handle_conclude_role_huddle(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if effects.concluded_huddle.is_some() {
            return Err("Huddle conclusion was already submitted in this turn.".to_string());
        }
        let conclusion = args
            .get("conclusion")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if conclusion.is_empty() {
            return Err("`conclusion` is required and cannot be empty.".to_string());
        }

        let room_repo = RoomRepo::new(self.db.clone());
        let room = room_repo
            .get(&scope.room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Current huddle room not found.".to_string())?;
        if !room.is_active_huddle() {
            return Err("Current room is not an active role huddle.".to_string());
        }
        if room.huddle_lead_agent_id != scope.agent_id {
            return Err("Only the Role Lead of this huddle can conclude and report back to the main group.".to_string());
        }

        effects.concluded_huddle = Some(conclusion.to_string());
        Ok("Recorded final huddle conclusion. One will publish your synthesized opinion back to the main group and archive this huddle once your turn ends.".to_string())
    }
}

impl PlatformToolGroup for HuddleToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        let mut specs = Vec::new();
        if scope.allow_open_huddle {
            let members_desc = if scope.huddle_peer_summary.trim().is_empty() {
                "Optional subset of same-role teammates (member key like \"ag_6\" or display name) to invite. Omit to invite all same-role peers."
                    .to_string()
            } else {
                format!(
                    "Optional subset of same-role teammates (member key or display name; available: {}). Omit to invite all.",
                    scope.huddle_peer_summary
                )
            };
            let items_schema = json!({ "type": "string" });
            specs.push(McpToolSpec {
                name: "open_role_huddle",
                description: "Open a temporary Agent-First internal role huddle with your same-role teammates (potentially on different CLI models). Prefer opening one for irreversible/high-rework decisions (tech selection, dependencies, core schemas/API contracts, architecture/license boundaries), multi-option trade-offs, formal design/spec deliverables, or explicit user requests; skip for localized single-point edits or factual lookups. Explicitly specify which main-group room_doc_ids, journal_ids, or message_ranges to share read-only so peers stay focused.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "description": "Concise human-readable topic title (<= 40 chars, shown on sidebar & main-group card)."
                        },
                        "brief": {
                            "type": "string",
                            "description": "Ultra-compact Agent-First internal briefing (telegraphic English + symbolic notation, <=10 lines, NO prose essays; reference shared room_doc_ids instead of pasting background; if >600 chars One auto-offloads it into a huddle working doc by reference)."
                        },
                        "member_names": {
                            "type": "array",
                            "items": items_schema,
                            "description": members_desc
                        },
                        "room_doc_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Optional list of main-group room document IDs (e.g. [3]) you explicitly share read-only with huddle peers. Only include docs needed for this discussion; peers cannot read any main-group doc outside this list."
                        },
                        "journal_ids": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional list of main-group stage report / weekly rollup journal IDs (e.g. [\"jrn_...\"]) you explicitly share read-only with huddle peers."
                        },
                        "message_ranges": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "start_msg_id": { "type": "integer" },
                                    "end_msg_id": { "type": "integer" }
                                },
                                "required": ["start_msg_id"]
                            },
                            "description": "Optional list of inclusive main-group message ID windows ({start_msg_id, end_msg_id}, max 40 msgs each) you explicitly authorize huddle peers to inspect read-only."
                        }
                    },
                    "required": ["title", "brief"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        if scope.allow_conclude_huddle {
            specs.push(McpToolSpec {
                name: "conclude_role_huddle",
                description: "Conclude this Agent-First internal role huddle and publish the decoded, human-readable final conclusion back to the main group as the Role Lead (archiving this huddle read-only). Only call this when teammates have converged and no unresolved human decision is required.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "conclusion": {
                            "type": "string",
                            "description": "Clear, natural, self-contained human-readable final report in the main group's language (natural Chinese if the main group is Chinese), fully decoded from the huddle discussion and all referenced huddle-local working docs. Strictly NEVER leak raw internal shorthand, telegraphic English, peer banter, or huddle-local REF:#N doc IDs (the main group cannot see huddle docs)."
                        }
                    },
                    "required": ["conclusion"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        specs
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "open_role_huddle" => Some(self.handle_open_role_huddle(args, scope, effects)),
            "conclude_role_huddle" => Some(self.handle_conclude_role_huddle(args, scope, effects)),
            _ => None,
        }
    }
}
