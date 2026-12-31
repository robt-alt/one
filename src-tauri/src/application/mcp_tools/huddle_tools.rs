use serde_json::{json, Map, Value};

use crate::application::orchestrator::huddle_runner::{
    find_ineligible_huddle_requests, select_huddle_invitees,
};
use crate::domain::agent::normalize_role_key;
use crate::infra::mcp::{
    McpHuddleOpenRequest, McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope,
    PlatformToolGroup,
};
use crate::infra::sqlite::{room_repo::RoomRepo, Database};

/// Upper-layer One platform tools for autonomous Role Huddle coordination (same-role peer review
/// and cross-role Role Lead alignment):
/// - `open_role_huddle`: exposed ONLY to a main-group Role Lead who has >=1 eligible same-role
///   teammate or other Role Lead and no active huddle chaired by this Lead in this main group.
/// - `conclude_role_huddle`: exposed ONLY to the chairing Role Lead inside an active huddle.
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
        let (same_role_peers, other_role_leads) = room.huddle_invitees_for(&scope.agent_id);
        if same_role_peers.is_empty() && other_role_leads.is_empty() {
            return Err(
                "No eligible same-role teammates or other Role Leads exist in this room."
                    .to_string(),
            );
        }
        if let Ok(Some(existing)) = room_repo.find_active_huddle_for_lead(&room.id, &scope.agent_id)
        {
            return Err(format!(
                "You already have an active huddle («{}»). Please conclude or wait for it first.",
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

        let format_eligible_pool = || {
            let mut parts = Vec::new();
            if !same_role_peers.is_empty() {
                let peers_s = same_role_peers
                    .iter()
                    .map(|p| format!("{} ({})", p.agent.id, p.effective_name()))
                    .collect::<Vec<_>>()
                    .join(", ");
                parts.push(format!("same-role teammates: {peers_s}"));
            }
            if !other_role_leads.is_empty() {
                let leads_s = other_role_leads
                    .iter()
                    .map(|p| {
                        format!(
                            "{} ({}) [{}]",
                            p.agent.id,
                            p.effective_name(),
                            normalize_role_key(&p.agent.title)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                parts.push(format!("other Role Leads: {leads_s}"));
            }
            parts.join(" | ")
        };

        if member_names.is_empty() && same_role_peers.is_empty() {
            return Err(format!(
                "You have no same-role teammates. To open a cross-role huddle with other Role Leads, explicitly specify `member_names` ({}).",
                format_eligible_pool()
            ));
        }
        if !member_names.is_empty() {
            let ineligible = find_ineligible_huddle_requests(
                &room,
                me,
                &same_role_peers,
                &other_role_leads,
                &member_names,
            );
            if !ineligible.is_empty() {
                return Err(format!(
                    "Only your same-role teammates or other roles' Role Leads may be invited into a huddle. Ineligible `member_names`: {}. Eligible: {}.",
                    ineligible.join("; "),
                    format_eligible_pool()
                ));
            }
            if let Err(_) =
                select_huddle_invitees(me, &same_role_peers, &other_role_leads, &member_names)
            {
                return Err(format!(
                    "At least one eligible participant (other than yourself) must match `member_names`. Eligible: {}.",
                    format_eligible_pool()
                ));
            }
        }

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
            let has_peers = !scope.huddle_peer_summary.trim().is_empty();
            let has_other_leads = !scope.huddle_cross_role_leads_summary.trim().is_empty();
            let members_desc = match (has_peers, has_other_leads) {
                (true, true) => format!(
                    "Participants to invite (member key like \"ag_6\" or display name; max 4). Same-role teammates: {}. Other Role Leads (for cross-role alignment): {}. Omit to invite all same-role teammates; explicitly pass names to invite specific teammates and/or other Role Leads (never non-lead teammates from other roles).",
                    scope.huddle_peer_summary, scope.huddle_cross_role_leads_summary
                ),
                (true, false) => format!(
                    "Optional subset of same-role teammates (member key like \"ag_6\" or display name; max 4; available: {}). Omit to invite all same-role teammates.",
                    scope.huddle_peer_summary
                ),
                (false, true) => format!(
                    "REQUIRED list of other Role Leads to invite into a cross-role huddle (member key like \"ag_6\" or display name; max 4; available Role Leads: {}). Only Role Leads of other roles are eligible.",
                    scope.huddle_cross_role_leads_summary
                ),
                (false, false) => {
                    "Participants (member key like \"ag_6\" or display name; max 4) to invite."
                        .to_string()
                }
            };
            let items_schema = json!({ "type": "string" });
            specs.push(McpToolSpec {
                name: "open_role_huddle".into(),
                description: "Open a temporary Agent-First internal huddle to keep the main group clean for executive reporting and human decisions. Supports BOTH: (1) same-role peer review with your same-role teammates, and (2) cross-role alignment with OTHER roles' Role Leads ONLY (pass their keys/names in `member_names`). Prefer opening one for cross-role architecture/UX/API/risk alignment, irreversible/high-rework decisions, multi-option trade-offs, formal specs, or explicit user requests; skip for localized single-point edits or factual lookups. Explicitly specify read-only `room_doc_ids`, `journal_ids`, or `message_ranges` to share.".into(),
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
                name: "conclude_role_huddle".into(),
                description: "Conclude this Agent-First internal huddle and publish the decoded, human-readable executive conclusion back to the main group as the chairing Role Lead (archiving this huddle read-only). Only call this when participants have converged and no unresolved human decision is required.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "conclusion": {
                            "type": "string",
                            "description": "Clear, natural, self-contained human-readable executive report in the main group's language (natural Chinese if the main group is Chinese), fully decoded from the huddle discussion and all referenced huddle-local working docs. Strictly NEVER leak raw internal shorthand, telegraphic English, peer banter, or huddle-local REF:#N doc IDs (the main group cannot see huddle docs). Append `【结论: NEED_HUMAN】` on the final line whenever the conclusion asks the user to choose options or confirm before proceeding. Only append `[NEXT: @role ...]` if another main-group role outside this huddle still needs to take over next."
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
