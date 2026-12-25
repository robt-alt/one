use serde_json::{json, Map};
use std::collections::HashSet;

use crate::application::orchestrator::OrchestratorService;
use crate::application::room_service::RoomService;
use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::message::{attach_sys_msg, sys_meta, Message};
use crate::domain::orchestration::directives::{
    extract_done_flag, extract_next_hint, render_member_key_mentions,
};
use crate::domain::orchestration::prompt_builder::build_huddle_synthesize_prompt;
use crate::domain::room::{Room, RoomMember};
use crate::infra::mcp::McpHuddleOpenRequest;
use crate::infra::providers::process_runner::run_provider_turn;
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    message_repo::MessageRepo,
    room_repo::{NewRoomRecord, RoomRepo, SessionPatch},
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::DomainEvent;
use crate::shared::text::take_chars;

/// Default hop ceiling for internal Role Huddles so discussions converge crisply.
const HUDDLE_DEFAULT_MAX_HOPS: i32 = 6;
/// Timeout for the Lead's read-only final synthesis turn (seconds).
const HUDDLE_SYNTHESIS_TIMEOUT_SECS: u64 = 180;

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
            .filter_map(|s| {
                let q = s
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
                    .split(|c: char| {
                        c.is_whitespace() || matches!(c, '(' | '（' | ')' | '）' | '[' | ']')
                    })
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                Some((q, leading))
            })
            .collect();
        let mut matched: Vec<&'a RoomMember> = Vec::new();
        for p in all_peers {
            let eff = p.effective_name().to_ascii_lowercase();
            let base = p.agent.name.trim().to_ascii_lowercase();
            let id = p.agent.id.to_ascii_lowercase();
            if wanted
                .iter()
                .any(|(w, lead_tok)| *w == eff || *w == base || *w == id || *lead_tok == id)
            {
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
            .find_active_huddle_for_role(&parent.id, role_key)?
            .is_some()
        {
            return Err(AppError::conflict("huddle.already_active"));
        }

        let all_peers = parent.same_role_peers_for(lead_agent_id);
        let selected_peers: Vec<RoomMember> =
            select_huddle_peers(&lead, &all_peers, &req.member_names)
                .into_iter()
                .cloned()
                .collect();
        if selected_peers.is_empty() {
            return Err(AppError::invalid("huddle.no_peers"));
        }

        let mut member_ids: Vec<String> = Vec::new();
        if !parent.admin_agent_id.trim().is_empty() {
            member_ids.push(parent.admin_agent_id.clone());
        }
        member_ids.push(lead.agent.id.clone());
        for p in &selected_peers {
            if !member_ids.contains(&p.agent.id) {
                member_ids.push(p.agent.id.clone());
            }
        }

        let huddle_title = take_chars(req.title.trim(), 48);
        let huddle_title = if huddle_title.is_empty() {
            format!("{}内部讨论", role_label_zh(role_key))
        } else {
            huddle_title
        };

        let mut huddle = room_repo.create(&NewRoomRecord {
            name: huddle_title.clone(),
            kind: "group".to_string(),
            cwd: parent.cwd.clone(),
            workspace_id: parent.workspace_id.clone(),
            member_ids,
            auto_relay: true,
            max_hops: HUDDLE_DEFAULT_MAX_HOPS,
            pinned: false,
            blackboard: format!(
                "# 角色小群议题：{huddle_title}\n\n来源主群：{}\n主导骨干：{}\n\n{}",
                parent.name,
                lead.effective_name(),
                req.brief.trim()
            ),
            user_nickname: parent.user_nickname.clone(),
            avatar_emoji: lead.agent.avatar_emoji.clone(),
            avatar_color: lead.agent.avatar_color.clone(),
            avatar_url: String::new(),
            admin_enabled: parent.admin_enabled,
            admin_agent_id: parent.admin_agent_id.clone(),
            admin_provider: parent.admin_provider.clone(),
            admin_model: parent.admin_model.clone(),
            admin_effort: parent.admin_effort.clone(),
            parent_room_id: parent.id.clone(),
            parent_msg_id: None,
            huddle_role_key: role_key.to_string(),
            huddle_lead_agent_id: lead.agent.id.clone(),
            huddle_status: "active".to_string(),
            ..Default::default()
        })?;

        let mut participants_json = Vec::new();
        participants_json.push(json!({
            "id": lead.agent.id,
            "name": lead.effective_name(),
            "provider": lead.agent.provider,
            "is_lead": true,
        }));
        for p in &selected_peers {
            participants_json.push(json!({
                "id": p.agent.id,
                "name": p.effective_name(),
                "provider": p.agent.provider,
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
        card_meta.insert("huddle_role_key".to_string(), json!(role_key));
        card_meta.insert("huddle_lead_agent_id".to_string(), json!(lead.agent.id));
        card_meta.insert("huddle_lead_name".to_string(), json!(lead.effective_name()));
        card_meta.insert("huddle_status".to_string(), json!("active"));
        card_meta.insert("huddle_participants".to_string(), json!(participants_json));
        card_meta.insert(
            "huddle_brief_preview".to_string(),
            json!(take_chars(req.brief.trim(), 160)),
        );
        if let Some(trig_id) = parent_trigger_msg_id {
            card_meta.insert("parent_trigger_msg_id".to_string(), json!(trig_id));
        }

        let card_text = format!(
            "已发起角色小群「{}」（主骨干 {} 拉起 {} 并行讨论中…）",
            huddle.name,
            lead.effective_name(),
            participant_names.join("、")
        );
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
        let mut open_meta = Map::new();
        open_meta.insert("is_huddle_opening".to_string(), json!(true));
        open_meta.insert("provider".to_string(), json!(lead.agent.provider));
        open_meta.insert("avatar_emoji".to_string(), json!(lead.agent.avatar_emoji));
        open_meta.insert("avatar_color".to_string(), json!(lead.agent.avatar_color));
        open_meta.insert("title".to_string(), json!(lead.agent.title));
        open_meta.insert("triggered_by_name".to_string(), json!("发起角色小群"));
        let open_text = format!("【议题】{}\n\n{}", huddle.name, req.brief.trim());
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
        if let Ok(all_rooms) = room_repo.list() {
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
        );

        tracing::info!(
            "[huddle:opened] parent={} huddle={} role={} lead={} peers={}",
            parent.id,
            huddle.id,
            role_key,
            lead.agent.id,
            selected_peers.len()
        );
        Ok(huddle)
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
        if huddle.is_dissolved() || huddle.huddle_status == "concluded" {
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
        let final_conclusion = match explicit_conclusion.map(str::trim).filter(|s| !s.is_empty()) {
            Some(text) => text.to_string(),
            None => {
                self.resolve_huddle_synthesis(&huddle, lead_agent.as_ref(), &lead_display_name, &huddle_messages)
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
                cmeta.insert("triggered_by_name".to_string(), json!("角色小群汇总"));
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
                let rendered_conclusion =
                    render_member_key_mentions(&final_conclusion, &parent.members);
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
                    if !sender_id.is_empty() {
                        let _ = room_repo.update_session(
                            &parent.id,
                            sender_id,
                            &SessionPatch {
                                last_seen_msg_id: Some(posted.id),
                                ..Default::default()
                            },
                        );
                    }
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
        //    One-managed orphan external CLI session cleanup).
        let _ = room_repo.update_huddle_state(huddle_room_id, "concluded", None);
        let room_svc = RoomService::new(self.state.db.clone(), self.state.events.clone());
        let dissolved_room = match room_svc.dissolve(
            huddle_room_id,
            Some(self.state.sidecar.runtime_dir()),
            0,
        ) {
            Ok(res) => res.room,
            Err(_) => room_repo.get(huddle_room_id)?.unwrap_or(huddle.clone()),
        };

        // 5. Hand back to parent room's Group Admin so the main discussion continues seamlessly.
        if let Some(cmsg) = conclusion_msg_opt {
            if let Ok(Some(parent)) = room_repo.get(&huddle.parent_room_id) {
                if !parent.is_dissolved()
                    && !parent.paused
                    && parent.auto_relay
                    && parent.admin_enabled
                    && parent.kind == "group"
                {
                    let next_hint = extract_next_hint(&final_conclusion);
                    let reply_done = extract_done_flag(&final_conclusion);
                    if !reply_done || !next_hint.trim().is_empty() {
                        let hints = if next_hint.trim().is_empty() {
                            Vec::new()
                        } else {
                            vec![(lead_display_name.clone(), next_hint)]
                        };
                        let trigger_context = format!(
                            "角色小群「{}」已收敛并由 {} 汇总结论回主群，请决定主群下一步推进或收尾",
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

        // Fast path: if the Role Lead JUST authored the final substantive message after peers
        // already spoke, reuse it directly instead of burning an extra synthesis LLM roundtrip.
        if let Some(last) = substantive.last() {
            let lead_id = huddle.huddle_lead_agent_id.as_str();
            let peers_spoke = substantive.iter().any(|m| m.sender_id != lead_id);
            if !lead_id.is_empty() && last.sender_id == lead_id && peers_spoke {
                return last.content.trim().to_string();
            }
        }

        let transcript = substantive
            .iter()
            .rev()
            .take(12)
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
                format!("【{tag}】\n{}", take_chars(m.content.trim(), 1200))
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        if let Some(lead) = lead_agent {
            if !transcript.is_empty() {
                let (local_ctx, locale) = self.state.build_local_provider_ctx();
                let mut readonly_lead = lead.clone();
                readonly_lead.sandbox_mode = "readonly".to_string();
                let synth_prompt =
                    build_huddle_synthesize_prompt(&huddle.name, lead_name, &transcript, locale);
                let turn = run_provider_turn(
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
                )
                .await;
                if turn.error.is_empty() && !turn.text.trim().is_empty() {
                    return turn.text.trim().to_string();
                }
            }
        }

        // Deterministic fallback if synthesis LLM failed or transcript was empty.
        if let Some(last) = substantive.last() {
            return format!(
                "【角色小群「{}」汇总】\n\n{}",
                huddle.name,
                last.content.trim()
            );
        }
        format!("角色小群「{}」已结束讨论并归档。", huddle.name)
    }
}
