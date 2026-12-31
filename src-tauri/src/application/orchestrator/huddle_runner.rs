use serde_json::{json, Map};
use std::collections::HashSet;

use crate::application::orchestrator::OrchestratorService;
use crate::application::room_service::RoomService;
use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::message::{attach_sys_msg, sys_meta, Message};
use crate::domain::orchestration::directives::{
    extract_handoff_status, extract_next_hint, extract_reply_summary, render_member_key_mentions,
    strip_self_directives,
};
use crate::domain::orchestration::huddle_memory_capsule::build_huddle_synth_parent_header;
use crate::domain::orchestration::prompt_builder::build_huddle_synthesize_prompt;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room::{
    HuddleContextScope, Room, RoomMember, CROSS_ROLE_HUDDLE_KEY, MAX_HUDDLE_INVITEES,
};
use crate::domain::room_doc::{CreateRoomDocInput, RoomDoc};
use crate::infra::mcp::McpHuddleOpenRequest;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::session_cleanup::cleanup_ephemeral_provider_session;
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    journal_repo::JournalRepo,
    message_repo::MessageRepo,
    room_doc_repo::RoomDocRepo,
    room_repo::{NewRoomRecord, RoomRepo, SessionPatch},
    settings_repo::SettingsRepo,
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::DomainEvent;
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::{clean_short, strip_code, take_chars};

/// Default hop ceiling for internal Role Huddles so discussions converge crisply.
const HUDDLE_DEFAULT_MAX_HOPS: i32 = 6;
/// Timeout for the Lead's read-only final synthesis turn (seconds).
const HUDDLE_SYNTHESIS_TIMEOUT_SECS: u64 = 180;
/// Per-document and total character budgets for inlining huddle-local working docs into synthesis.
const HUDDLE_SYNTH_MAX_DOC_CHARS: usize = 8_000;
const HUDDLE_SYNTH_MAX_TOTAL_DOC_CHARS: usize = 18_000;

fn parse_member_query(raw: &str) -> Option<(String, String)> {
    let q = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .trim_start_matches('@')
        .trim()
        .to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    let leading = q
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | '（' | ')' | '）' | '[' | ']'))
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    Some((q, leading))
}

fn member_matches_query(member: &RoomMember, query: &(String, String)) -> bool {
    let (w, lead_tok) = query;
    let eff = member.effective_name().to_ascii_lowercase();
    let base = member.agent.name.trim().to_ascii_lowercase();
    let id = member.agent.id.to_ascii_lowercase();
    *w == eff || *w == base || *w == id || *lead_tok == id
}

/// Select same-role peers for a Role Huddle:
/// - Honors explicit `member_names` if any match existing same-role peers.
/// - Otherwise orders all same-role peers prioritizing distinct CLI providers first
///   (different from the Lead, then distinct from each other), followed by distinct models.
pub fn select_huddle_peers<'a>(
    lead: &RoomMember,
    all_peers: &[&'a RoomMember],
    requested_names: &[String],
) -> Vec<&'a RoomMember> {
    if !requested_names.is_empty() {
        let wanted: Vec<(String, String)> = requested_names
            .iter()
            .filter_map(|s| parse_member_query(s))
            .collect();
        let mut matched: Vec<&'a RoomMember> = Vec::new();
        for p in all_peers {
            if wanted.iter().any(|q| member_matches_query(p, q)) {
                matched.push(*p);
            }
        }
        if !matched.is_empty() {
            return matched;
        }
    }

    let mut remaining: Vec<&'a RoomMember> = all_peers.to_vec();
    let mut ordered: Vec<&'a RoomMember> = Vec::with_capacity(remaining.len());
    let mut seen_providers: HashSet<String> = HashSet::new();
    let mut seen_models: HashSet<String> = HashSet::new();
    seen_providers.insert(lead.agent.provider.to_ascii_lowercase());
    if !lead.agent.model.trim().is_empty() {
        seen_models.insert(lead.agent.model.trim().to_ascii_lowercase());
    }

    // Pass 1: distinct providers not yet represented.
    let mut leftover = Vec::new();
    for p in remaining.drain(..) {
        let prov = p.agent.provider.to_ascii_lowercase();
        if seen_providers.insert(prov) {
            if !p.agent.model.trim().is_empty() {
                seen_models.insert(p.agent.model.trim().to_ascii_lowercase());
            }
            ordered.push(p);
        } else {
            leftover.push(p);
        }
    }
    // Pass 2: distinct models within already-seen providers.
    let mut rest = Vec::new();
    for p in leftover {
        let model = p.agent.model.trim().to_ascii_lowercase();
        if !model.is_empty() && seen_models.insert(model) {
            ordered.push(p);
        } else {
            rest.push(p);
        }
    }
    ordered.extend(rest);
    ordered
}

/// Resolve huddle invitees strictly from `same_role_peers ∪ other_role_leads`:
/// - Empty `requested_names`: defaults to diversity-ordered same-role peers (capped at
///   `MAX_HUDDLE_INVITEES`). If the Lead has no same-role peers, returns `huddle.member_names_required`
///   so cross-role huddles NEVER blindly invite every Role Lead in the room.
/// - Non-empty `requested_names`: matches in requested order strictly within the eligible pool
///   (ignoring self, deduped, capped at `MAX_HUDDLE_INVITEES`). Non-lead members of other roles
///   are never eligible.
pub fn select_huddle_invitees<'a>(
    lead: &RoomMember,
    same_role_peers: &[&'a RoomMember],
    other_role_leads: &[&'a RoomMember],
    requested_names: &[String],
) -> AppResult<Vec<&'a RoomMember>> {
    if requested_names.is_empty() {
        if same_role_peers.is_empty() {
            return Err(AppError::invalid("huddle.member_names_required"));
        }
        return Ok(select_huddle_peers(lead, same_role_peers, &[])
            .into_iter()
            .take(MAX_HUDDLE_INVITEES)
            .collect());
    }

    let mut pool: Vec<&'a RoomMember> =
        Vec::with_capacity(same_role_peers.len() + other_role_leads.len());
    pool.extend_from_slice(same_role_peers);
    pool.extend_from_slice(other_role_leads);

    let mut matched: Vec<&'a RoomMember> = Vec::new();
    let mut seen_ids: HashSet<&str> = HashSet::new();
    for raw in requested_names {
        let Some(query) = parse_member_query(raw) else {
            continue;
        };
        if member_matches_query(lead, &query) {
            continue;
        }
        if let Some(&cand) = pool.iter().find(|m| member_matches_query(m, &query)) {
            if seen_ids.insert(cand.agent.id.as_str()) {
                matched.push(cand);
                if matched.len() >= MAX_HUDDLE_INVITEES {
                    break;
                }
            }
        }
    }

    if matched.is_empty() {
        return Err(AppError::invalid("huddle.no_matching_invitees"));
    }
    Ok(matched)
}

/// Inspect explicit `requested_names` and report any entry that does NOT match `lead`,
/// `same_role_peers`, or `other_role_leads` (for example, a non-lead member from another role
/// or an unknown name), suggesting that role's designated Role Lead when applicable.
pub fn find_ineligible_huddle_requests(
    room: &Room,
    lead: &RoomMember,
    same_role_peers: &[&RoomMember],
    other_role_leads: &[&RoomMember],
    requested_names: &[String],
) -> Vec<String> {
    let mut bad = Vec::new();
    for raw in requested_names {
        let Some(query) = parse_member_query(raw) else {
            continue;
        };
        if member_matches_query(lead, &query)
            || same_role_peers.iter().any(|m| member_matches_query(m, &query))
            || other_role_leads.iter().any(|m| member_matches_query(m, &query))
        {
            continue;
        }
        if let Some(other) = room.members.iter().find(|m| member_matches_query(m, &query)) {
            let rk = normalize_role_key(&other.agent.title);
            if let Some(role_lead) = room.role_lead_for(rk).filter(|l| l.agent.id != other.agent.id)
            {
                bad.push(format!(
                    "{raw} (not Role Lead of `{rk}`; invite {} ({}) instead)",
                    role_lead.agent.id,
                    role_lead.effective_name()
                ));
            } else {
                bad.push(format!("{raw} (role `{rk}` is not eligible for huddles)"));
            }
        } else {
            bad.push(format!("{raw} (not found in this room)"));
        }
    }
    bad
}

/// Decide whether concluding a huddle should wake the parent main group's Group Admin.
/// Keeps the main group clean and focused on executive reports for the user:
/// - Never resumes Group Admin when waiting on the human (`NEED_HUMAN` / `[WAIT_USER]`).
/// - Resumes Group Admin ONLY when the conclusion declares an explicit downstream agent `[NEXT: ...]`.
pub(crate) fn should_resume_parent_admin_after_huddle(final_conclusion: &str) -> (bool, String) {
    if extract_handoff_status(final_conclusion) == "NEED_HUMAN" {
        return (false, String::new());
    }
    let next_hint = extract_next_hint(final_conclusion);
    let trimmed = next_hint.trim();
    if trimmed.is_empty() {
        return (false, String::new());
    }
    (true, trimmed.to_string())
}

const MAX_HUDDLE_SHARED_DOCS: usize = 8;
const MAX_HUDDLE_SHARED_JOURNALS: usize = 6;
const MAX_HUDDLE_SHARED_MSG_RANGES: usize = 4;
const MAX_HUDDLE_MSG_RANGE_SPAN: i64 = 39;

/// Extract unambiguous explicit room-document citations (`群文档 #3`, `群内文档 #3`, `Room Doc #3`)
/// authored by the Role Lead inside their opening brief (never bare `#3`, to avoid false positives).
fn extract_explicit_room_doc_ids_from_brief(brief: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let lower = brief.to_ascii_lowercase();
    let bytes = brief.as_bytes();
    let lower_bytes = lower.as_bytes();
    let prefixes: [&str; 4] = ["群内文档", "群文档", "room doc", "room_doc"];
    let mut idx = 0usize;
    while idx < bytes.len() {
        let matched_len = prefixes
            .iter()
            .find(|p| lower_bytes[idx..].starts_with(p.as_bytes()))
            .map(|p| p.len());
        let Some(plen) = matched_len else {
            // Advance by one UTF-8 scalar cleanly.
            let ch_len = brief[idx..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            idx += ch_len;
            continue;
        };
        let mut cursor = idx + plen;
        // Parse one or more `#N` citations immediately following the explicit prefix (e.g. `群文档 #3、#4`).
        loop {
            while let Some(ch) = brief[cursor..].chars().next() {
                if ch.is_whitespace() || ch == '：' || ch == ':' {
                    cursor += ch.len_utf8();
                } else {
                    break;
                }
            }
            let Some(hash_ch) = brief[cursor..].chars().next() else {
                break;
            };
            if hash_ch != '#' && hash_ch != '＃' {
                break;
            }
            cursor += hash_ch.len_utf8();
            let num_start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor == num_start {
                break;
            }
            if let Ok(id) = brief[num_start..cursor].parse::<i64>() {
                if id > 0 && !out.contains(&id) {
                    out.push(id);
                }
            }
            // Check if another `#M` follows a separator (`、`, `,`, `，`, `/`, `&`).
            let mut sep_cursor = cursor;
            while let Some(ch) = brief[sep_cursor..].chars().next() {
                if ch.is_whitespace() {
                    sep_cursor += ch.len_utf8();
                } else {
                    break;
                }
            }
            if let Some(sep) = brief[sep_cursor..].chars().next() {
                if matches!(sep, ',' | '，' | '、' | '/' | '&') {
                    cursor = sep_cursor + sep.len_utf8();
                    continue;
                }
            }
            break;
        }
        idx = cursor.max(idx + plen);
    }
    out
}

/// Extract unambiguous platform journal IDs (`jrn_...`) explicitly cited in the Lead's brief.
fn extract_explicit_journal_ids_from_brief(brief: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = brief.as_bytes();
    let mut idx = 0usize;
    while idx + 4 <= bytes.len() {
        if &bytes[idx..idx + 4] == b"jrn_" {
            let prev_ok = idx == 0
                || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
            if prev_ok {
                let mut end = idx + 4;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'_'
                        || bytes[end] == b'-')
                {
                    end += 1;
                }
                if end > idx + 4 {
                    let cand = &brief[idx..end];
                    if !out.iter().any(|x| x == cand) {
                        out.push(cand.to_string());
                    }
                    idx = end;
                    continue;
                }
            }
        }
        idx += 1;
    }
    out
}

/// Validate and normalize the Role Lead's requested main-group read-only context scope strictly
/// against `parent_room_id`, dropping any cross-room or non-existent IDs.
fn resolve_huddle_context_scope(
    db: &Database,
    parent_room_id: &str,
    req: &McpHuddleOpenRequest,
) -> HuddleContextScope {
    let doc_repo = RoomDocRepo::new(db.clone());
    let mut room_doc_ids = Vec::new();
    for did in req
        .room_doc_ids
        .iter()
        .copied()
        .chain(extract_explicit_room_doc_ids_from_brief(&req.brief))
    {
        if did <= 0 || room_doc_ids.contains(&did) || room_doc_ids.len() >= MAX_HUDDLE_SHARED_DOCS {
            continue;
        }
        if doc_repo
            .get_in_room(parent_room_id, did)
            .ok()
            .flatten()
            .is_some()
        {
            room_doc_ids.push(did);
        }
    }

    let journal_repo = JournalRepo::new(db.clone());
    let mut journal_ids = Vec::new();
    for jid in req
        .journal_ids
        .iter()
        .cloned()
        .chain(extract_explicit_journal_ids_from_brief(&req.brief))
    {
        let trimmed = jid.trim();
        if trimmed.is_empty()
            || journal_ids.iter().any(|x| x == trimmed)
            || journal_ids.len() >= MAX_HUDDLE_SHARED_JOURNALS
        {
            continue;
        }
        if let Ok(Some(journal)) = journal_repo.get(trimmed) {
            if journal.room_id == parent_room_id {
                journal_ids.push(journal.id);
            }
        }
    }

    let mut message_ranges = Vec::new();
    for &(a, b) in &req.message_ranges {
        if a <= 0 || b <= 0 || message_ranges.len() >= MAX_HUDDLE_SHARED_MSG_RANGES {
            continue;
        }
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let capped_hi = hi.min(lo.saturating_add(MAX_HUDDLE_MSG_RANGE_SPAN));
        if !message_ranges.contains(&(lo, capped_hi)) {
            message_ranges.push((lo, capped_hi));
        }
    }

    HuddleContextScope {
        room_doc_ids,
        journal_ids,
        message_ranges,
    }
}

fn format_huddle_scope_blackboard_note(scope: &HuddleContextScope) -> String {
    if scope.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    if !scope.room_doc_ids.is_empty() {
        let ids = scope
            .room_doc_ids
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join("、");
        parts.push(format!("主群文档 {ids}"));
    }
    if !scope.journal_ids.is_empty() {
        parts.push(format!("主群阶段报告 {}", scope.journal_ids.join("、")));
    }
    if !scope.message_ranges.is_empty() {
        let ranges = scope
            .message_ranges
            .iter()
            .map(|(a, b)| if a == b { format!("#{a}") } else { format!("#{a}~#{b}") })
            .collect::<Vec<_>>()
            .join("、");
        parts.push(format!("主群消息区间 {ranges}"));
    }
    format!("\n\n主骨干授权只读范围：{}", parts.join("｜"))
}

impl OrchestratorService {
    /// Spawn a child Role Huddle under `parent_room_id`, insert a clickable progress card in the
    /// main group, post the Lead's opening brief in the huddle, and fan out Round 1 in parallel
    /// to all selected same-role peers so heterogeneous CLI bases opine independently.
    pub fn start_role_huddle(
        &self,
        parent_room_id: &str,
        lead_agent_id: &str,
        req: &McpHuddleOpenRequest,
        parent_trigger_msg_id: Option<i64>,
    ) -> AppResult<Room> {
        self.start_role_huddle_inner(parent_room_id, lead_agent_id, req, parent_trigger_msg_id, None)
    }

    fn start_role_huddle_inner(
        &self,
        parent_room_id: &str,
        lead_agent_id: &str,
        req: &McpHuddleOpenRequest,
        parent_trigger_msg_id: Option<i64>,
        extra_opening_meta: Option<Map<String, serde_json::Value>>,
    ) -> AppResult<Room> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());

        let parent = room_repo
            .get(parent_room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if parent.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if parent.kind != "group" || parent.is_huddle() {
            return Err(AppError::invalid("huddle.parent_must_be_main_group"));
        }
        let lead = parent
            .members
            .iter()
            .find(|m| m.agent.id == lead_agent_id)
            .ok_or_else(|| AppError::not_found("room.member_not_found"))?
            .clone();
        if !lead.is_role_lead {
            return Err(AppError::forbidden("huddle.lead_only"));
        }

        let role_key = normalize_role_key(&lead.agent.title);
        if room_repo
            .find_active_huddle_for_lead(&parent.id, &lead.agent.id)?
            .is_some()
        {
            return Err(AppError::conflict("huddle.already_active"));
        }

        let (same_role_peers, other_role_leads) = parent.huddle_invitees_for(lead_agent_id);
        if same_role_peers.is_empty() && other_role_leads.is_empty() {
            return Err(AppError::invalid("huddle.no_peers"));
        }
        let selected_peers: Vec<RoomMember> = select_huddle_invitees(
            &lead,
            &same_role_peers,
            &other_role_leads,
            &req.member_names,
        )?
        .into_iter()
        .cloned()
        .collect();
        if selected_peers.is_empty() {
            return Err(AppError::invalid("huddle.no_peers"));
        }

        let is_cross_role = selected_peers
            .iter()
            .any(|p| normalize_role_key(&p.agent.title) != role_key);
        let effective_role_key = if is_cross_role {
            CROSS_ROLE_HUDDLE_KEY
        } else {
            role_key
        };

        let mut member_ids: Vec<String> = Vec::new();
        member_ids.push(lead.agent.id.clone());
        for p in &selected_peers {
            if !member_ids.contains(&p.agent.id) {
                member_ids.push(p.agent.id.clone());
            }
        }

        let huddle_title = take_chars(req.title.trim(), 48);
        let huddle_title = if huddle_title.is_empty() {
            if is_cross_role {
                "跨角色专题讨论".to_string()
            } else {
                format!("{}内部讨论", role_label_zh(role_key))
            }
        } else {
            huddle_title
        };

        let context_scope = resolve_huddle_context_scope(&self.state.db, &parent.id, req);
        let scope_bb_note = format_huddle_scope_blackboard_note(&context_scope);

        let mut huddle = room_repo.create(&NewRoomRecord {
            name: huddle_title.clone(),
            kind: "group".to_string(),
            cwd: parent.cwd.clone(),
            workspace_id: parent.workspace_id.clone(),
            member_ids: member_ids.clone(),
            auto_relay: true,
            max_hops: HUDDLE_DEFAULT_MAX_HOPS,
            pinned: false,
            // Keep huddle blackboard ultra-lean (never duplicate full `req.brief` here!).
            blackboard: format!(
                "TOPIC: {huddle_title} | PARENT: {} | LEAD: {}{scope_bb_note}",
                parent.name,
                lead.effective_name()
            ),
            user_nickname: parent.user_nickname.clone(),
            avatar_emoji: lead.agent.avatar_emoji.clone(),
            avatar_color: lead.agent.avatar_color.clone(),
            avatar_url: String::new(),
            // Agent-First huddles use deterministic Lead-chaired routing (no Group Admin LLM).
            admin_enabled: false,
            admin_agent_id: String::new(),
            admin_provider: parent.admin_provider.clone(),
            admin_model: parent.admin_model.clone(),
            admin_effort: parent.admin_effort.clone(),
            parent_room_id: parent.id.clone(),
            parent_msg_id: None,
            huddle_role_key: effective_role_key.to_string(),
            huddle_lead_agent_id: lead.agent.id.clone(),
            huddle_status: "active".to_string(),
            huddle_context_scope: context_scope.clone(),
            ..Default::default()
        })?;

        // Clean-session huddle start (NO `fork_from_session_id`): forking a long-lived parent CLI
        // session cold-prefills 200k-500k parent tokens with zero KV-cache hit per participant.
        // Instead, each participant receives a compact read-only Parent-Room Memory Capsule
        // (parent goal, blackboard, milestones, active-phase decisions, and personal Stage Reports)
        // plus Lead-authorized read-only docs/ranges on their first huddle turn.

        let mut participants_json = Vec::new();
        participants_json.push(json!({
            "id": lead.agent.id,
            "name": lead.effective_name(),
            "provider": lead.agent.provider,
            "role": role_key,
            "is_lead": true,
        }));
        for p in &selected_peers {
            participants_json.push(json!({
                "id": p.agent.id,
                "name": p.effective_name(),
                "provider": p.agent.provider,
                "role": normalize_role_key(&p.agent.title),
                "is_lead": false,
            }));
        }
        let participant_names: Vec<String> = selected_peers
            .iter()
            .map(|p| format!("{}({})", p.effective_name(), p.agent.provider))
            .collect();

        let mut card_meta = sys_meta(
            "huddle_card_active",
            json!({
                "title": huddle.name,
                "lead": lead.effective_name(),
                "peers": participant_names.join("、"),
            }),
        );
        card_meta.insert("is_huddle_card".to_string(), json!(true));
        card_meta.insert("huddle_room_id".to_string(), json!(huddle.id));
        card_meta.insert("huddle_title".to_string(), json!(huddle.name));
        card_meta.insert("huddle_role_key".to_string(), json!(effective_role_key));
        card_meta.insert("huddle_lead_agent_id".to_string(), json!(lead.agent.id));
        card_meta.insert("huddle_lead_name".to_string(), json!(lead.effective_name()));
        card_meta.insert("huddle_status".to_string(), json!("active"));
        card_meta.insert("huddle_participants".to_string(), json!(participants_json));
        card_meta.insert(
            "huddle_brief_preview".to_string(),
            json!(take_chars(req.brief.trim(), 160)),
        );
        if !context_scope.is_empty() {
            card_meta.insert("huddle_context_scope".to_string(), json!(context_scope));
        }
        if let Some(trig_id) = parent_trigger_msg_id {
            card_meta.insert("parent_trigger_msg_id".to_string(), json!(trig_id));
        }

        let card_text = if is_cross_role {
            format!(
                "已发起跨角色小群「{}」（主骨干 {} 拉起 {} 并行对齐中…）",
                huddle.name,
                lead.effective_name(),
                participant_names.join("、")
            )
        } else {
            format!(
                "已发起角色小群「{}」（主骨干 {} 拉起 {} 并行讨论中…）",
                huddle.name,
                lead.effective_name(),
                participant_names.join("、")
            )
        };
        let card_msg = msg_repo.add(
            &parent.id,
            "system",
            "system",
            "系统",
            &card_text,
            &[],
            &[],
            &card_meta,
            None,
        )?;
        if let Ok(Some(updated_huddle)) =
            room_repo.update_huddle_state(&huddle.id, "active", Some(card_msg.id))
        {
            huddle = updated_huddle;
        }

        // Post the Lead's opening brief inside the huddle so Round 1 peers have complete context.
        // Pass-by-reference offload: if the brief exceeds 600 chars, store full content in a
        // huddle-local working doc so the huddle chat stream stays ultra-compact and peers read
        // full details strictly on demand via MCP.
        const HUDDLE_BRIEF_INLINE_MAX_CHARS: usize = 600;
        let trimmed_brief = req.brief.trim();
        let mut open_meta = Map::new();
        open_meta.insert("is_huddle_opening".to_string(), json!(true));
        open_meta.insert("provider".to_string(), json!(lead.agent.provider));
        open_meta.insert("avatar_emoji".to_string(), json!(lead.agent.avatar_emoji));
        open_meta.insert("avatar_color".to_string(), json!(lead.agent.avatar_color));
        open_meta.insert("title".to_string(), json!(lead.agent.title));
        open_meta.insert(
            "triggered_by_name".to_string(),
            json!(if is_cross_role {
                "发起跨角色小群"
            } else {
                "发起角色小群"
            }),
        );
        if let Some(extra) = extra_opening_meta {
            for (k, v) in extra {
                open_meta.insert(k, v);
            }
        }
        let open_text = if trimmed_brief.chars().count() > HUDDLE_BRIEF_INLINE_MAX_CHARS {
            let doc_repo = RoomDocRepo::new(self.state.db.clone());
            let doc_title = format!("Brief: {}", take_chars(&huddle.name, 64));
            let doc_summary = take_chars(trimmed_brief, 84);
            if let Ok(saved_doc) = doc_repo.create(
                &huddle.id,
                &CreateRoomDocInput {
                    title: doc_title.clone(),
                    category: "note".to_string(),
                    summary: doc_summary.clone(),
                    content: trimmed_brief.to_string(),
                    author_agent_id: lead.agent.id.clone(),
                    author_name: lead.effective_name().to_string(),
                    source_msg_id: None,
                    parent_doc_id: None,
                    relation: String::new(),
                },
            ) {
                open_meta.insert(
                    "room_docs".to_string(),
                    json!([{
                        "id": saved_doc.id,
                        "title": saved_doc.title,
                        "category": saved_doc.category,
                        "summary": saved_doc.summary,
                        "version": saved_doc.version,
                        "action": "created",
                    }]),
                );
                if let Ok(docs) = doc_repo.list_by_room(&huddle.id, 50) {
                    self.state.events.emit(DomainEvent::RoomDocsChanged {
                        room_id: huddle.id.clone(),
                        docs,
                    });
                }
                format!(
                    "[TOPIC] {}\n[REF:#{}] Full brief offloaded to huddle working doc #{} (fetch on demand via MCP)\n[SUMMARY] {}",
                    huddle.name,
                    saved_doc.id,
                    saved_doc.id,
                    take_chars(trimmed_brief, 220)
                )
            } else {
                format!("[TOPIC] {}\n\n{}", huddle.name, trimmed_brief)
            }
        } else {
            format!("[TOPIC] {}\n\n{}", huddle.name, trimmed_brief)
        };
        let open_msg = msg_repo.add(
            &huddle.id,
            "agent",
            &lead.agent.id,
            lead.effective_name(),
            &open_text,
            &[],
            &[],
            &open_meta,
            None,
        )?;
        let _ = room_repo.update_session(
            &huddle.id,
            &lead.agent.id,
            &SessionPatch {
                last_seen_msg_id: Some(open_msg.id),
                ..Default::default()
            },
        );
        let _ = room_repo.mark_read(&huddle.id, open_msg.id);
        if let Ok(Some(fresh)) = room_repo.get(&huddle.id) {
            huddle = fresh;
        }

        self.state
            .events
            .emit(DomainEvent::MessageCreated { message: card_msg });
        self.state
            .events
            .emit(DomainEvent::MessageCreated { message: open_msg.clone() });
        if let Ok(all_rooms) = room_repo.list_in_space(&huddle.space_id) {
            self.state
                .events
                .emit(DomainEvent::RoomsChanged { rooms: all_rooms });
        }

        // Mark Lead as required on this trace so Round 1 peers emitting `[DONE]` cannot stop
        // the huddle before the Lead reviews peer views and synthesizes or escalates.
        self.state
            .set_required_members(open_msg.id, std::slice::from_ref(&lead.agent.id));

        let peer_ids: Vec<String> = selected_peers.iter().map(|p| p.agent.id.clone()).collect();
        self.dispatch_wave(
            &huddle.id,
            peer_ids,
            1,
            Some(open_msg.id),
            Some(open_msg.id),
            &lead.agent.id,
            lead.effective_name(),
            huddle.admin_enabled,
            crate::application::orchestrator::WaveExecutionMode::Parallel,
        );

        tracing::info!(
            "[huddle:opened] parent={} huddle={} role={} lead={} peers={}",
            parent.id,
            huddle.id,
            effective_role_key,
            lead.agent.id,
            selected_peers.len()
        );
        Ok(huddle)
    }

    /// User-triggered one-click adversarial blind-spot peer review ("找队友复核") targeting a
    /// Role Lead's solo message in the main group. Opens a Role Huddle pre-scoped to that message
    /// (and any room docs it produced) and flags it so concluding feeds back into personal calibration.
    pub fn start_peer_review_huddle(
        &self,
        parent_room_id: &str,
        target_msg_id: i64,
    ) -> AppResult<Room> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());

        let parent = room_repo
            .get(parent_room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if parent.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if parent.kind != "group" || parent.is_huddle() {
            return Err(AppError::invalid("huddle.parent_must_be_main_group"));
        }
        let target_msg = msg_repo
            .get(target_msg_id)?
            .filter(|m| m.room_id == parent.id)
            .ok_or_else(|| AppError::not_found("message.not_found"))?;
        if target_msg.sender_type != "agent" || target_msg.sender_id.trim().is_empty() {
            return Err(AppError::invalid("huddle.lead_only"));
        }
        let lead_id = target_msg.sender_id.trim().to_string();
        let lead = parent
            .members
            .iter()
            .find(|m| m.agent.id == lead_id)
            .ok_or_else(|| AppError::not_found("room.member_not_found"))?;
        if !lead.is_role_lead {
            return Err(AppError::forbidden("huddle.lead_only"));
        }
        if parent.same_role_peers_for(&lead_id).is_empty() {
            return Err(AppError::invalid("huddle.no_peers"));
        }

        let mut doc_ids: Vec<i64> = Vec::new();
        let mut first_doc_title = String::new();
        if let Some(arr) = target_msg.meta.get("room_docs").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(|v| v.as_i64()).filter(|&n| n > 0) {
                    if !doc_ids.contains(&id) {
                        doc_ids.push(id);
                    }
                    if first_doc_title.is_empty() {
                        if let Some(t) = item.get("title").and_then(|v| v.as_str()) {
                            first_doc_title = t.trim().to_string();
                        }
                    }
                }
            }
        }
        let topic_seed = if !first_doc_title.is_empty() {
            first_doc_title
        } else {
            target_msg
                .content
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("方案")
                .trim_start_matches(['#', '*', '-', '>', ' '])
                .to_string()
        };
        let title = format!("复核：{}", take_chars(&topic_seed, 28));
        let doc_hint = if doc_ids.is_empty() {
            String::new()
        } else {
            let ids = doc_ids
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" | DOCS: {ids}")
        };
        let excerpt = take_chars(target_msg.content.trim(), 480);
        let brief = format!(
            "TASK: Adversarial blind-spot peer review of Lead solo reply (main-group msg #{target_msg_id}{doc_hint}).\n\
             GOAL: Do NOT rubber-stamp. Hunt for hidden risks, missing trade-offs, cross-platform/concurrency/security/license blind spots, broken assumptions, and concrete overturners.\n\
             VERDICT_TAG: If the original reply is completely solid with zero material blind spots or revisions needed, include standalone `[PEER_REVIEW_PASS]` in huddle notes; otherwise list concrete missed dimensions.\n\
             LEAD_EXCERPT:\n{excerpt}"
        );

        let req = McpHuddleOpenRequest {
            title,
            brief,
            member_names: Vec::new(),
            room_doc_ids: doc_ids,
            journal_ids: Vec::new(),
            message_ranges: vec![(target_msg.id, target_msg.id)],
        };
        let mut opening_extra = Map::new();
        opening_extra.insert("is_peer_review_huddle".to_string(), json!(true));
        opening_extra.insert("peer_review_target_msg_id".to_string(), json!(target_msg.id));
        self.start_role_huddle_inner(
            parent_room_id,
            &lead_id,
            &req,
            Some(target_msg.id),
            Some(opening_extra),
        )
    }

    /// Transition an active Role Huddle to `awaiting_human` and update the parent-room progress
    /// card so the user sees a prominent amber "待拍板" cue in both the main stream and sidebar.
    pub fn mark_huddle_awaiting_human(&self, huddle_room_id: &str, reason: &str) {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let Ok(Some(room)) = room_repo.get(huddle_room_id) else {
            return;
        };
        if !room.is_active_huddle() || room.huddle_status == "awaiting_human" {
            return;
        }
        let Ok(Some(updated)) = room_repo.update_huddle_state(huddle_room_id, "awaiting_human", None)
        else {
            return;
        };
        if let Some(pmid) = updated.parent_msg_id {
            let mut patch = Map::new();
            patch.insert("huddle_status".to_string(), json!("awaiting_human"));
            patch.insert(
                "huddle_wait_reason".to_string(),
                json!(take_chars(reason.trim(), 180)),
            );
            attach_sys_msg(
                &mut patch,
                "huddle_card_awaiting_human",
                json!({ "title": updated.name }),
            );
            if let Ok(Some(updated_card)) = msg_repo.patch_meta(pmid, &patch) {
                self.state
                    .events
                    .emit(DomainEvent::MessageUpdated { message: updated_card });
            }
        }
        self.state
            .events
            .emit(DomainEvent::RoomUpdated { room: updated });
        tracing::info!("[huddle:awaiting_human] huddle={}", huddle_room_id);
    }

    /// Called when the human user sends a message into an `awaiting_human` Role Huddle:
    /// flips the huddle and its parent-room progress card back to `active`.
    pub fn resume_huddle_from_user(&self, huddle_room_id: &str) {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let Ok(Some(room)) = room_repo.get(huddle_room_id) else {
            return;
        };
        if !room.is_huddle() || room.is_dissolved() || room.huddle_status != "awaiting_human" {
            return;
        }
        let Ok(Some(updated)) = room_repo.update_huddle_state(huddle_room_id, "active", None)
        else {
            return;
        };
        if let Some(pmid) = updated.parent_msg_id {
            let mut patch = Map::new();
            patch.insert("huddle_status".to_string(), json!("active"));
            patch.insert("huddle_wait_reason".to_string(), json!(""));
            attach_sys_msg(
                &mut patch,
                "huddle_card_active",
                json!({ "title": updated.name }),
            );
            if let Ok(Some(updated_card)) = msg_repo.patch_meta(pmid, &patch) {
                self.state
                    .events
                    .emit(DomainEvent::MessageUpdated { message: updated_card });
            }
        }
        self.state
            .events
            .emit(DomainEvent::RoomUpdated { room: updated });
        tracing::info!("[huddle:resumed_by_user] huddle={}", huddle_room_id);
    }

    /// Conclude a Role Huddle, synthesize the final opinion (when `explicit_conclusion` is `None`),
    /// publish the Role Lead's unified opinion back to the parent main group, update the parent
    /// progress card to `concluded`, archive/dissolve the huddle (cleaning orphan CLI sessions),
    /// and resume parent-room Group Admin routing if appropriate.
    pub async fn conclude_role_huddle(
        &self,
        huddle_room_id: &str,
        explicit_conclusion: Option<&str>,
        abort_running: bool,
    ) -> AppResult<Room> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let agent_repo = AgentRepo::new(self.state.db.clone());

        let Some(_guard) = self.state.try_begin_huddle_conclusion(huddle_room_id) else {
            return room_repo
                .get(huddle_room_id)?
                .ok_or_else(|| AppError::not_found("room.not_found"));
        };

        let huddle = room_repo
            .get(huddle_room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if !huddle.is_huddle() {
            return Err(AppError::invalid("huddle.not_a_huddle"));
        }
        if huddle.is_dissolved()
            || matches!(huddle.huddle_status.as_str(), "concluded" | "terminated")
        {
            return Ok(huddle);
        }

        if abort_running {
            let _ = self.abort_room_tasks_silently(huddle_room_id);
        }

        let lead_member = huddle
            .members
            .iter()
            .find(|m| m.agent.id == huddle.huddle_lead_agent_id)
            .cloned();
        let lead_agent = match lead_member.as_ref() {
            Some(m) => Some(m.agent.clone()),
            None if !huddle.huddle_lead_agent_id.is_empty() => {
                agent_repo.get(&huddle.huddle_lead_agent_id)?
            }
            None => None,
        };
        let lead_display_name = lead_member
            .as_ref()
            .map(|m| m.effective_name().to_string())
            .or_else(|| lead_agent.as_ref().map(|a| a.name.clone()))
            .unwrap_or_else(|| "主骨干".to_string());

        let huddle_messages = msg_repo.list(huddle_room_id, 0, 120).unwrap_or_default();
        let huddle_docs = RoomDocRepo::new(self.state.db.clone())
            .list_by_room(huddle_room_id, 16)
            .unwrap_or_default();
        let huddle_doc_ids: Vec<i64> = huddle_docs.iter().map(|d| d.id).collect();
        let (_, locale) = self.state.build_local_provider_ctx();
        let final_conclusion = match explicit_conclusion.map(str::trim).filter(|s| !s.is_empty()) {
            Some(text) if !needs_human_decoding(text, locale, &huddle_doc_ids) => text.to_string(),
            Some(raw_draft) => {
                tracing::warn!(
                    "[huddle:decode_guard] huddle={} explicit conclusion looked like raw Agent-First wire; running Lead human-translation synthesis",
                    huddle.id
                );
                self.resolve_huddle_synthesis(
                    &huddle,
                    lead_agent.as_ref(),
                    &lead_display_name,
                    &huddle_messages,
                    &huddle_docs,
                    Some(raw_draft),
                )
                .await
            }
            None => {
                self.resolve_huddle_synthesis(
                    &huddle,
                    lead_agent.as_ref(),
                    &lead_display_name,
                    &huddle_messages,
                    &huddle_docs,
                    None,
                )
                .await
            }
        };

        // 1. Post synthesized conclusion into parent main group (if parent is still active).
        let mut conclusion_msg_opt: Option<Message> = None;
        if let Ok(Some(parent)) = room_repo.get(&huddle.parent_room_id) {
            if !parent.is_dissolved() {
                let mut cmeta = Map::new();
                cmeta.insert("is_huddle_conclusion".to_string(), json!(true));
                cmeta.insert("huddle_room_id".to_string(), json!(huddle.id));
                cmeta.insert("huddle_title".to_string(), json!(huddle.name));
                cmeta.insert("huddle_role_key".to_string(), json!(huddle.huddle_role_key));
                cmeta.insert(
                    "triggered_by_name".to_string(),
                    json!(if huddle.is_cross_role_huddle() {
                        "跨角色小群汇总"
                    } else {
                        "角色小群汇总"
                    }),
                );
                if let Some(ref ag) = lead_agent {
                    cmeta.insert("agent_id".to_string(), json!(ag.id));
                    cmeta.insert("provider".to_string(), json!(ag.provider));
                    cmeta.insert("avatar_emoji".to_string(), json!(ag.avatar_emoji));
                    cmeta.insert("avatar_color".to_string(), json!(ag.avatar_color));
                    cmeta.insert("title".to_string(), json!(ag.title));
                }
                let sender_id = lead_agent
                    .as_ref()
                    .map(|a| a.id.as_str())
                    .unwrap_or(&huddle.huddle_lead_agent_id);
                let stripped_pass = strip_peer_review_pass_tag(&final_conclusion);
                attach_huddle_conclusion_routing_meta(&mut cmeta, &stripped_pass, &parent.members);
                let rendered_conclusion = strip_self_directives(&render_member_key_mentions(
                    &stripped_pass,
                    &parent.members,
                ));
                let mut participant_ids: Vec<String> = Vec::new();
                if !sender_id.trim().is_empty() {
                    participant_ids.push(sender_id.trim().to_string());
                }
                for m in &huddle.members {
                    let aid = m.agent.id.trim();
                    if !aid.is_empty() && !participant_ids.iter().any(|x| x == aid) {
                        participant_ids.push(aid.to_string());
                    }
                }
                let code_marker = match locale {
                    PromptLocale::ZhCn => " [代码] ",
                    PromptLocale::EnUs => " [code] ",
                };
                let huddle_self_digest = clean_short(&rendered_conclusion, 640, code_marker);
                if !huddle_self_digest.is_empty() {
                    cmeta.insert("huddle_self_digest".to_string(), json!(huddle_self_digest));
                }
                if !participant_ids.is_empty() {
                    cmeta.insert("huddle_participant_ids".to_string(), json!(participant_ids));
                }
                if let Ok(posted) = msg_repo.add(
                    &parent.id,
                    "agent",
                    sender_id,
                    &lead_display_name,
                    &rendered_conclusion,
                    &[],
                    &[],
                    &cmeta,
                    None,
                ) {
                    // Do NOT advance `sender_id`'s parent `last_seen_msg_id` past `posted.id`:
                    // this conclusion was produced in the ephemeral huddle session, so the Lead's
                    // main room session MUST receive it once on its next unread catch-up.
                    self.state
                        .events
                        .emit(DomainEvent::MessageCreated { message: posted.clone() });
                    conclusion_msg_opt = Some(posted);
                }
            }
        }

        // 2. Update parent room's Huddle Progress Card to `concluded`.
        if let Some(pmid) = huddle.parent_msg_id {
            let mut patch = Map::new();
            patch.insert("huddle_status".to_string(), json!("concluded"));
            patch.insert("huddle_wait_reason".to_string(), json!(""));
            patch.insert(
                "huddle_conclusion_preview".to_string(),
                json!(take_chars(&final_conclusion, 160)),
            );
            if let Some(ref cmsg) = conclusion_msg_opt {
                patch.insert("huddle_conclusion_msg_id".to_string(), json!(cmsg.id));
            }
            attach_sys_msg(
                &mut patch,
                "huddle_card_concluded",
                json!({ "title": huddle.name, "lead": lead_display_name }),
            );
            if let Ok(Some(updated_card)) = msg_repo.patch_meta(pmid, &patch) {
                self.state
                    .events
                    .emit(DomainEvent::MessageUpdated { message: updated_card });
            }
        }

        // 3. Mark `huddle_status = "concluded"` and dissolve huddle (single clean archive notice +
        //    pool eviction + One-managed orphan external CLI session cleanup).
        let _ = room_repo.update_huddle_state(huddle_room_id, "concluded", None);
        let mut room_svc = RoomService::new(self.state.db.clone(), self.state.events.clone());
        if let Some(pool) = self.state.runtime_pool.get().cloned() {
            room_svc = room_svc.with_runtime_pool(pool);
        }
        let dissolved_room = match room_svc.dissolve(
            huddle_room_id,
            Some(self.state.sidecar.runtime_dir()),
            0,
        ) {
            Ok(res) => res.room,
            Err(_) => room_repo.get(huddle_room_id)?.unwrap_or(huddle.clone()),
        };

        // 4. If this huddle was triggered via one-click "找队友复核" on a solo Lead reply,
        //    feed the peer-review outcome into the Lead's personal calibration loop:
        //    - Verified solid (`[PEER_REVIEW_PASS]` without P0/VETO flags) -> `solo_ok` (fair decay)
        //    - Material blind spots surfaced -> `solo_miss` (`peer_review_catch`)
        if let Some(opening) = huddle_messages.iter().find(|m| {
            m.meta
                .get("is_peer_review_huddle")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        }) {
            let target_msg_id = opening
                .meta
                .get("peer_review_target_msg_id")
                .and_then(|v| v.as_i64());
            if let Some(distiller) = self.state.experience_distiller.get() {
                let clean_final = strip_peer_review_pass_tag(&final_conclusion);
                if !huddle.huddle_lead_agent_id.trim().is_empty() && !clean_final.trim().is_empty() {
                    let is_clean_pass =
                        peer_review_marked_clean_pass(&huddle_messages, &final_conclusion);
                    let defect_note = if is_clean_pass {
                        String::new()
                    } else {
                        take_chars(clean_final.trim(), 240)
                    };
                    distiller.record_role_lead_calibration_outcome(
                        &huddle.parent_room_id,
                        huddle.huddle_lead_agent_id.trim(),
                        if is_clean_pass { "solo_ok" } else { "solo_miss" },
                        if is_clean_pass { "peer_review_pass" } else { "peer_review_catch" },
                        if is_clean_pass { 0 } else { 1 },
                        target_msg_id,
                        "",
                        &defect_note,
                        0.0,
                        true,
                    );
                }
            }
        }

        // 5. Hand back to parent room's Group Admin ONLY when the huddle conclusion explicitly
        //    declares a downstream agent handoff `[NEXT: ...]` (not waiting on human / not NEED_HUMAN),
        //    keeping the main group calm and focused on crisp executive reports for the user.
        if let Some(cmsg) = conclusion_msg_opt {
            if let Ok(Some(parent)) = room_repo.get(&huddle.parent_room_id) {
                if !parent.is_dissolved()
                    && !parent.paused
                    && parent.auto_relay
                    && parent.admin_enabled
                    && parent.kind == "group"
                {
                    let (should_resume, next_hint) =
                        should_resume_parent_admin_after_huddle(&final_conclusion);
                    if should_resume {
                        let huddle_kind = if huddle.is_cross_role_huddle() {
                            "跨角色小群"
                        } else {
                            "角色小群"
                        };
                        let hints = vec![(lead_display_name.clone(), next_hint)];
                        let trigger_context = format!(
                            "{huddle_kind}「{}」已收敛并由 {} 汇总结论回主群，请按其明确的下一步交接推进",
                            huddle.name, lead_display_name
                        );
                        self.spawn_admin_routing(
                            parent.id,
                            cmsg.id,
                            cmsg.id,
                            2,
                            vec![lead_display_name],
                            trigger_context,
                            hints,
                            Vec::new(),
                        );
                    }
                }
            }
        }

        tracing::info!(
            "[huddle:concluded] parent={} huddle={}",
            huddle.parent_room_id,
            huddle.id
        );
        Ok(dissolved_room)
    }

    async fn resolve_huddle_synthesis(
        &self,
        huddle: &Room,
        lead_agent: Option<&crate::domain::agent::Agent>,
        lead_name: &str,
        messages: &[Message],
        working_docs: &[RoomDoc],
        lead_draft: Option<&str>,
    ) -> String {
        let substantive: Vec<&Message> = messages
            .iter()
            .filter(|m| {
                m.sender_type != "system"
                    && !m
                        .meta
                        .get("is_huddle_opening")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    && !m
                        .meta
                        .get("is_admin_intervention")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    && !m.content.trim().is_empty()
            })
            .collect();

        // Always decode & translate through the Lead's clean stateless synthesis turn: internal
        // huddle messages use Agent-First compressed notation and huddle-local `REF:#id` docs
        // that must NEVER be copied verbatim into the main group.
        let (local_ctx, locale) = self.state.build_local_provider_ctx();
        let synth_input =
            build_huddle_synthesis_input(messages, working_docs, lead_draft, locale);

        if let Some(lead) = lead_agent {
            if !synth_input.is_empty() {
                let emit_parent_status = |status: &str| {
                    if !huddle.parent_room_id.is_empty() {
                        self.state.events.emit(DomainEvent::AgentStatus {
                            room_id: huddle.parent_room_id.clone(),
                            agent_id: lead.id.clone(),
                            agent_name: lead_name.to_string(),
                            avatar_emoji: lead.avatar_emoji.clone(),
                            avatar_color: lead.avatar_color.clone(),
                            status: status.to_string(),
                            trace_id: None,
                            parent_msg_id: huddle.parent_msg_id,
                            hop: None,
                            replace_msg_id: None,
                            triggered_by_name: if status == "thinking" {
                                if huddle.is_cross_role_huddle() {
                                    "跨角色小群汇总".to_string()
                                } else {
                                    "角色小群汇总".to_string()
                                }
                            } else {
                                String::new()
                            },
                            session_id: String::new(),
                            error: String::new(),
                            status_code: String::new(),
                            status_params: Map::new(),
                        });
                    }
                };

                let mut readonly_lead = lead.clone();
                readonly_lead.sandbox_mode = "readonly".to_string();
                let room_repo = RoomRepo::new(self.state.db.clone());
                // Run synthesis on a clean disposable session (no parent session fork) with a
                // compact parent goal/blackboard anchor prepended when available.
                let synth_input_with_parent = if !huddle.parent_room_id.trim().is_empty() {
                    if let Ok(Some(parent)) = room_repo.get(&huddle.parent_room_id) {
                        if let Some(hdr) =
                            build_huddle_synth_parent_header(&parent.active_goal, &parent.blackboard)
                        {
                            format!("{hdr}\n\n{synth_input}")
                        } else {
                            synth_input.clone()
                        }
                    } else {
                        synth_input.clone()
                    }
                } else {
                    synth_input.clone()
                };
                let synth_prompt = build_huddle_synthesize_prompt(
                    &huddle.name,
                    lead_name,
                    &synth_input_with_parent,
                    locale,
                );
                emit_parent_status("thinking");
                let huddle_ctrl = TurnControl::standalone(
                    format!("huddle_synth_{}", huddle.id),
                    huddle.space_id.clone(),
                );
                let turn = run_provider_turn_controlled(
                    &readonly_lead.provider,
                    &readonly_lead,
                    huddle,
                    &synth_prompt,
                    "",
                    "",
                    &[],
                    HUDDLE_SYNTHESIS_TIMEOUT_SECS,
                    Some(&local_ctx),
                    None,
                    &huddle_ctrl,
                )
                .await;
                emit_parent_status("idle");

                // Immediately reap the disposable 1-shot huddle synthesis session across all CLIs,
                // strictly protecting live parent-room and active room sessions.
                let synth_sid = turn.session_id.trim().to_string();
                if !synth_sid.is_empty() {
                    let protected = room_repo
                        .list_known_provider_session_ids()
                        .unwrap_or_default();
                    let fallback_ws = default_workspace_dir();
                    let settings = SettingsRepo::new(self.state.db.clone())
                        .get(&fallback_ws)
                        .unwrap_or_else(|_| {
                            crate::domain::settings::AppSettings::with_defaults(&fallback_ws)
                        });
                    let runtime_dir = self.state.sidecar.runtime_dir().to_path_buf();
                    let provider_name = readonly_lead.provider.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        cleanup_ephemeral_provider_session(
                            &provider_name,
                            &synth_sid,
                            &protected,
                            &settings,
                            Some(runtime_dir.as_path()),
                        );
                    })
                    .await;
                }

                if turn.error.is_empty() && !turn.text.trim().is_empty() {
                    return turn.text.trim().to_string();
                }
                tracing::warn!(
                    "[huddle:synth_failed] huddle={} lead={} err={}",
                    huddle.id,
                    lead.id,
                    turn.error
                );
            }
        }

        // Deterministic fallback if synthesis LLM failed or transcript was empty.
        let huddle_kind = if huddle.is_cross_role_huddle() {
            "跨角色小群"
        } else {
            "角色小群"
        };
        if let Some(raw) = lead_draft.map(str::trim).filter(|s| !s.is_empty()) {
            return format!("【{huddle_kind}「{}」汇总】\n\n{}", huddle.name, raw);
        }
        if let Some(last) = substantive.last() {
            return format!(
                "【{huddle_kind}「{}」汇总】\n\n{}",
                huddle.name,
                last.content.trim()
            );
        }
        format!("{huddle_kind}「{}」已结束讨论并归档。", huddle.name)
    }
}

/// Remove internal `[PEER_REVIEW_PASS]` marker before posting a huddle conclusion to the main group.
fn strip_peer_review_pass_tag(text: &str) -> String {
    text.lines()
        .map(|l| l.replace("[PEER_REVIEW_PASS]", "").replace("[peer_review_pass]", ""))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// True when a peer-review huddle explicitly confirmed no material blind spots (`[PEER_REVIEW_PASS]`
/// in non-opening huddle turns or conclusion) without any P0 risk / VETO override.
fn peer_review_marked_clean_pass(huddle_messages: &[Message], final_conclusion: &str) -> bool {
    let mut saw_pass = final_conclusion
        .to_ascii_uppercase()
        .contains("[PEER_REVIEW_PASS]");
    let mut saw_blocking_flag = false;
    for m in huddle_messages {
        if m.sender_type == "system"
            || m.meta
                .get("is_huddle_opening")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            continue;
        }
        let upper = m.content.to_ascii_uppercase();
        if upper.contains("[PEER_REVIEW_PASS]") {
            saw_pass = true;
        }
        if upper.contains("RISK[P0]") || upper.contains("VETO:") {
            saw_blocking_flag = true;
        }
    }
    saw_pass && !saw_blocking_flag
}

/// Remove fenced code blocks and inline backtick spans so prose-level guardrails do not penalize
/// code symbols, file paths, or CLI flags.
fn strip_inline_code_and_fences(text: &str) -> String {
    let no_fences = strip_code(text);
    let mut out = String::with_capacity(no_fences.len());
    let mut in_tick = false;
    for ch in no_fences.chars() {
        if ch == '`' {
            in_tick = !in_tick;
            out.push(' ');
        } else if !in_tick {
            out.push(ch);
        }
    }
    out
}

/// Detect wire `REF:#N` pointers or dangling huddle-local working doc `#N` references that do not
/// exist in the parent main group. Main-group doc IDs (outside `huddle_doc_ids`) are unaffected.
fn contains_huddle_doc_ref(plain: &str, huddle_doc_ids: &[i64]) -> bool {
    let bytes = plain.as_bytes();
    let upper = plain.to_ascii_uppercase();
    let ubytes = upper.as_bytes();

    // 1. Explicit pass-by-reference wire marker: `REF:#<digits>` (with optional space).
    let mut idx = 0usize;
    while idx + 4 <= ubytes.len() {
        if &ubytes[idx..idx + 4] == b"REF:" {
            let left_ok = idx == 0
                || !(ubytes[idx - 1].is_ascii_alphanumeric() || ubytes[idx - 1] == b'_');
            if left_ok {
                let mut cur = idx + 4;
                while cur < ubytes.len() && ubytes[cur].is_ascii_whitespace() {
                    cur += 1;
                }
                if cur < ubytes.len() && ubytes[cur] == b'#' {
                    cur += 1;
                    if cur < ubytes.len() && ubytes[cur].is_ascii_digit() {
                        return true;
                    }
                }
            }
        }
        idx += 1;
    }

    if huddle_doc_ids.is_empty() {
        return false;
    }

    // 2. Dangling `#<id>` reference matching one of this huddle's own working documents.
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let left_ok =
                i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if left_ok {
                let mut end = i + 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end > i + 1 {
                    let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
                    if right_ok {
                        if let Ok(id) = plain[i + 1..end].parse::<i64>() {
                            if huddle_doc_ids.contains(&id) {
                                return true;
                            }
                        }
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    false
}

/// Deterministic exit-boundary guardrail: returns `true` if a candidate main-group conclusion still
/// looks like raw Agent-First internal wire (dangling huddle-local `REF:#N` / doc IDs, symbolic
/// wire markers, or non-Chinese telegraphic output on a `zh-CN` room) and therefore must be
/// decoded & translated via `resolve_huddle_synthesis` before posting to the main group.
pub(crate) fn needs_human_decoding(
    text: &str,
    locale: PromptLocale,
    huddle_doc_ids: &[i64],
) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let plain = strip_inline_code_and_fences(trimmed);
    let upper = plain.to_ascii_uppercase();

    if contains_huddle_doc_ref(&plain, huddle_doc_ids) {
        return true;
    }

    if upper.contains("[AGENT_FIRST")
        || upper.contains("EVID[")
        || upper.contains("RISK[")
        || upper.contains("DECIDE[")
    {
        return true;
    }

    let arrow_count = plain.chars().filter(|&c| c == '⇒').count();
    if arrow_count >= 2 {
        return true;
    }

    let mut wire_prefix_lines = 0usize;
    for line in plain.lines() {
        let stripped = line
            .trim_start()
            .trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | '*' | '•'))
            .trim_start();
        let line_upper = stripped.to_ascii_uppercase();
        if line_upper.starts_with("POS:")
            || line_upper.starts_with("VETO:")
            || line_upper.starts_with("ACK:")
            || line_upper.starts_with("DELTA:")
            || stripped.starts_with("Δ:")
        {
            wire_prefix_lines += 1;
        }
    }
    if wire_prefix_lines >= 2 || (wire_prefix_lines >= 1 && arrow_count >= 1) {
        return true;
    }

    if locale == PromptLocale::ZhCn {
        let mut cjk = 0usize;
        let mut ascii_alpha = 0usize;
        for ch in plain.chars() {
            if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
                cjk += 1;
            } else if ch.is_ascii_alphabetic() {
                ascii_alpha += 1;
            }
        }
        let total = cjk + ascii_alpha;
        if total >= 40 && cjk * 100 < total * 15 {
            return true;
        }
    }

    false
}

/// Assemble the complete synthesis input for `build_huddle_synthesize_prompt`, including:
/// 1. Opening topic brief (constraints & original question)
/// 2. Chronological internal huddle chat turns
/// 3. Full huddle-local working docs (pass-by-reference drafts invisible to the main group)
/// 4. Optional Lead raw draft (if `conclude_role_huddle` tripped `needs_human_decoding`)
pub(crate) fn build_huddle_synthesis_input(
    messages: &[Message],
    working_docs: &[RoomDoc],
    lead_draft: Option<&str>,
    locale: PromptLocale,
) -> String {
    let mut blocks: Vec<String> = Vec::new();

    if let Some(opening) = messages.iter().find(|m| {
        m.meta
            .get("is_huddle_opening")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && !m.content.trim().is_empty()
    }) {
        let label = match locale {
            PromptLocale::ZhCn => "【小群开题背景与约束】",
            PromptLocale::EnUs => "[Huddle Opening Brief & Constraints]",
        };
        blocks.push(format!("{label}\n{}", take_chars(opening.content.trim(), 1200)));
    }

    let substantive: Vec<&Message> = messages
        .iter()
        .filter(|m| {
            m.sender_type != "system"
                && !m
                    .meta
                    .get("is_huddle_opening")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                && !m
                    .meta
                    .get("is_admin_intervention")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                && !m.content.trim().is_empty()
        })
        .collect();

    if !substantive.is_empty() {
        let chat_transcript = substantive
            .iter()
            .rev()
            .take(16)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|m| {
                let prov = m
                    .meta
                    .get("provider")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let tag = if prov.is_empty() {
                    m.sender_name.clone()
                } else {
                    format!("{} ({prov})", m.sender_name)
                };
                format!("【{tag}】\n{}", take_chars(m.content.trim(), 1500))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        blocks.push(chat_transcript);
    }

    if !working_docs.is_empty() {
        let mut sorted_docs: Vec<&RoomDoc> = working_docs.iter().collect();
        sorted_docs.sort_by_key(|d| d.id);
        let mut doc_entries = Vec::new();
        let mut remaining_budget = HUDDLE_SYNTH_MAX_TOTAL_DOC_CHARS;
        for doc in sorted_docs {
            if remaining_budget < 200 {
                break;
            }
            let cap = HUDDLE_SYNTH_MAX_DOC_CHARS.min(remaining_budget);
            let body = take_chars(doc.content.trim(), cap);
            remaining_budget = remaining_budget.saturating_sub(body.chars().count());
            let author = if doc.author_name.trim().is_empty() {
                "member"
            } else {
                doc.author_name.trim()
            };
            doc_entries.push(format!(
                "--- Huddle Working Doc #{} (v{} · {} · by {}) ---\n{}",
                doc.id, doc.version, doc.title, author, body
            ));
        }
        if !doc_entries.is_empty() {
            let docs_header = match locale {
                PromptLocale::ZhCn => {
                    "=== 小群内部工作文档（仅本小群可见，主群不可见；请完整消化并翻译其中结论，严禁在主群结论里残留 REF:#编号 或这些小群文档号） ==="
                }
                PromptLocale::EnUs => {
                    "=== Huddle-Local Working Docs (NOT visible in main group; fully absorb & translate their conclusions—NEVER leave REF:#id or these huddle doc numbers in the main-group report) ==="
                }
            };
            blocks.push(format!("{docs_header}\n\n{}", doc_entries.join("\n\n")));
        }
    }

    if let Some(raw) = lead_draft.map(str::trim).filter(|s| !s.is_empty()) {
        let draft_header = match locale {
            PromptLocale::ZhCn => {
                "【主骨干待解码原始草稿（含内部速记或小群引用，必须彻底翻译为面向主群的正常中文，严禁照抄）】"
            }
            PromptLocale::EnUs => {
                "[Lead Raw Draft Requiring Human Translation (contains internal shorthand or huddle refs; fully rewrite into natural main-group prose)]"
            }
        };
        blocks.push(format!("{draft_header}\n{}", take_chars(raw, 2400)));
    }

    blocks.join("\n\n")
}

/// Extract structured routing metadata (`handoff_status`, `next_hint`, `summary`) from a huddle's
/// synthesized conclusion before self-directives are stripped, keeping huddle conclusions at full
/// parity with normal replies and work-order reports for Hop-1 routing.
pub(crate) fn attach_huddle_conclusion_routing_meta(
    cmeta: &mut Map<String, serde_json::Value>,
    raw_conclusion: &str,
    parent_members: &[RoomMember],
) {
    let handoff_status = extract_handoff_status(raw_conclusion);
    if !handoff_status.is_empty() {
        cmeta.insert("handoff_status".to_string(), json!(handoff_status));
    }
    let next_hint = render_member_key_mentions(&extract_next_hint(raw_conclusion), parent_members);
    if !next_hint.trim().is_empty() {
        cmeta.insert("next_hint".to_string(), json!(next_hint.trim()));
    }
    let summary =
        render_member_key_mentions(&extract_reply_summary(raw_conclusion), parent_members);
    if !summary.trim().is_empty() {
        cmeta.insert("summary".to_string(), json!(summary.trim()));
    }
}

#[cfg(test)]
#[path = "huddle_runner_tests.rs"]
mod tests;
