use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, Agent};
use crate::domain::message::Message;
use crate::domain::orchestration::admin_prompt_builder::{
    build_admin_prompt, build_coarse_role_admin_prompts, build_compact_local_admin_prompts,
};
use crate::domain::orchestration::directives::extract_mentions;
use crate::domain::orchestration::loop_detector::{assess_relay_loop, TurnTraceNode};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::routing_pipeline::{
    apply_coarse_role_decision, run_admin_post_pipeline, run_admin_pre_pipeline,
    should_use_two_stage_routing, AdminPostInput, AdminPreInput, AdminPreOutcome,
    CoarseRoleOutcome,
};
use crate::domain::orchestration::routing_rules::{
    detect_active_hop1_prior_speaker_id, detect_hop1_prior_context, extract_json_object,
    parse_admin_decision, AdminDecision, RerouteHint,
};
use crate::domain::room::{Room, RoomMember};
use crate::infra::providers::builtin_local::{
    admin_coarse_role_json_schema_str, admin_decision_json_schema_str,
};
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::registry::{adapter_capabilities, default_admin_provider_id};
use crate::infra::providers::LocalProviderContext;
use crate::shared::text::take_chars;

fn collect_distinct_roles(candidates: &[RoomMember]) -> Vec<String> {
    let mut roles = Vec::new();
    for m in candidates {
        let rk = normalize_role_key(&m.agent.title).to_string();
        if rk != "coordination" && !roles.contains(&rk) {
            roles.push(rk);
        }
    }
    roles
}

/// Extract the highest-priority structured `meta.handoff_status` from the immediately preceding
/// agent wave (`NEED_HUMAN` > `BLOCK` > `APPROVED`).
fn extract_last_wave_handoff_status(
    recent_messages: &[Message],
    last_speakers: &[String],
    hop: i32,
) -> String {
    if hop <= 1 {
        return String::new();
    }
    let mut saw_block = false;
    let mut saw_approved = false;
    for msg in recent_messages
        .iter()
        .rev()
        .filter(|m| m.sender_type == "agent")
        .take(last_speakers.len().max(1))
    {
        let st = msg
            .meta
            .get("handoff_status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        match st {
            "NEED_HUMAN" => return "NEED_HUMAN".to_string(),
            "BLOCK" => saw_block = true,
            "APPROVED" => saw_approved = true,
            _ => {}
        }
    }
    if saw_block {
        "BLOCK".to_string()
    } else if saw_approved {
        "APPROVED".to_string()
    } else {
        String::new()
    }
}

/// Execute the complete Group Admin routing chain:
/// 1. Pure pre-LLM rules (`CandidatePoolRule` -> `NoCandidateGuardRule` -> `RerouteRoleFastPathRule` -> `NonSelfRelayFilterRule`)
/// 2A. Large-group Stage-1 coarse role narrowing (`CoarseRoleRoutingRule`, when candidates > 8 & >= 2 roles)
/// 2B. Semantic LLM member decision (`LlmAdminDecisionRule`, with one self-heal retry if session resume drifted)
/// 3. Pure post-LLM guard rules (`MandatoryMentionGuardRule` -> `RerouteFallbackGuardRule`)
#[allow(clippy::too_many_arguments)]
pub async fn decide_next_speakers(
    room: &Room,
    recent_messages: &[Message],
    incremental_messages: Option<&[Message]>,
    last_speakers: &[String],
    required_ids: &[String],
    wave_hints: &[(String, String)],
    reroute_hints: &[RerouteHint],
    excluded_ids: &HashSet<String>,
    round_speaker_counts: &HashMap<String, usize>,
    trace_nodes: &[TurnTraceNode],
    round_root_text: &str,
    hop: i32,
    max_hops: i32,
    trigger_context: &str,
    session_id: &str,
    local_ctx: &LocalProviderContext,
    locale: PromptLocale,
) -> AdminDecision {
    // Stage 1: Pure pre-LLM Chain of Responsibility
    let active_prior_speaker_id = detect_active_hop1_prior_speaker_id(
        recent_messages,
        room,
        excluded_ids,
        hop,
        last_speakers,
        reroute_hints,
    );
    let pre = run_admin_pre_pipeline(&AdminPreInput {
        room,
        last_speakers,
        reroute_hints,
        excluded_ids,
        active_prior_speaker_id: active_prior_speaker_id.as_deref(),
        hop,
        session_id,
    });
    let mut ctx = match pre {
        AdminPreOutcome::Handled(dec) => return dec,
        AdminPreOutcome::Proceed(ctx) => ctx,
    };

    let id_to_name: HashMap<&str, String> = room
        .members
        .iter()
        .map(|m| (m.agent.id.as_str(), m.effective_name().to_string()))
        .collect();
    let required_names: Vec<String> = required_ids
        .iter()
        .filter_map(|id| id_to_name.get(id.as_str()).cloned())
        .collect();

    let prior_ctx = detect_hop1_prior_context(
        recent_messages,
        room,
        &ctx.all_eligible,
        hop,
        last_speakers,
    );
    let last_handoff_status = extract_last_wave_handoff_status(recent_messages, last_speakers, hop);
    let id_to_name_owned: HashMap<String, String> = room
        .members
        .iter()
        .map(|m| (m.agent.id.clone(), m.effective_name().to_string()))
        .collect();
    let loop_warning = if hop > 1 && reroute_hints.is_empty() {
        let hints_joined = wave_hints
            .iter()
            .map(|(_, h)| h.as_str())
            .collect::<Vec<_>>()
            .join("；");
        let proposed_targets = extract_mentions(&hints_joined, &ctx.candidates, "", false);
        let assessment = assess_relay_loop(trace_nodes, &proposed_targets, &id_to_name_owned);
        if assessment.signal.is_loop() {
            assessment.signal.format_warning(locale)
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let admin_id = room.admin_agent_id.trim();
    let admin_agent = room.admin_agent.as_ref();
    let provider = admin_agent
        .map(|a| a.provider.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if room.admin_provider.trim().is_empty() {
                default_admin_provider_id()
            } else {
                room.admin_provider.trim()
            }
        });
    let model = admin_agent
        .map(|a| a.model.clone())
        .unwrap_or_else(|| room.admin_model.clone());
    let effort = admin_agent
        .map(|a| a.reasoning_effort.clone())
        .unwrap_or_else(|| room.admin_effort.clone());

    let synth_agent = Agent {
        id: admin_id.to_string(),
        name: admin_agent
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "群管理员".to_string()),
        title: String::new(),
        personality: String::new(),
        avatar_emoji: "👑".to_string(),
        avatar_color: "#d97706".to_string(),
        provider: provider.to_string(),
        model,
        reasoning_effort: effort,
        role_prompt: String::new(),
        default_cwd: room.cwd.clone(),
        sandbox_mode: "readonly".to_string(),
        enabled_skills: Vec::new(),
        node_id: String::new(),
        ephemeral_order_id: String::new(),
        max_parallel_tasks: None,
        created_at: 0.0,
        updated_at: 0.0,
    };

    let caps = adapter_capabilities(provider);
    let use_compact_schema = caps
        .as_ref()
        .map(|c| c.supports_json_schema)
        .unwrap_or(false);
    let can_resume_session = caps
        .as_ref()
        .map(|c| c.supports_session_resume)
        .unwrap_or(true);
    let allow_stop = hop > 1 && reroute_hints.is_empty();
    let must_pick = !reroute_hints.is_empty();
    let has_prior_speaker = hop == 1 && !must_pick && prior_ctx.has_prior_speaker();
    let has_prior_turn_steps =
        hop == 1 && !must_pick && !has_prior_speaker && prior_ctx.has_prior_turn_steps();
    let has_pending_handoff = hop == 1 && !must_pick && prior_ctx.has_pending_handoff();

    // Stage 2A: Large-group two-stage coarse role narrowing (> 8 candidates & >= 2 roles).
    // Narrows by canonical intent/role first (<= 7 roles) and short-circuits in 0ms if unique.
    if should_use_two_stage_routing(&ctx.candidates) {
        let coarse_roles = collect_distinct_roles(&ctx.candidates);
        let ctx_slice = &recent_messages[recent_messages.len().saturating_sub(10)..];
        let (coarse_sys, coarse_usr) = build_coarse_role_admin_prompts(
            room,
            &ctx.candidates,
            ctx_slice,
            last_speakers,
            &required_names,
            wave_hints,
            reroute_hints,
            round_speaker_counts,
            &loop_warning,
            round_root_text,
            &prior_ctx,
            hop,
            trigger_context,
            allow_stop,
            locale,
        );
        let (coarse_prompt, coarse_agent) = if use_compact_schema {
            let mut a = synth_agent.clone();
            a.role_prompt = coarse_sys;
            (coarse_usr, a)
        } else {
            (format!("{coarse_sys}\n\n{coarse_usr}"), synth_agent.clone())
        };
        let coarse_ctx = LocalProviderContext {
            sidecar: local_ctx.sidecar.clone(),
            runtime_dir: local_ctx.runtime_dir.clone(),
            ollama_base_url: local_ctx.ollama_base_url.clone(),
            builtin_default_model: local_ctx.builtin_default_model.clone(),
            acp_agents: local_ctx.acp_agents.clone(),
            provider_configs: local_ctx.provider_configs.clone(),
            json_schema: if use_compact_schema {
                Some(admin_coarse_role_json_schema_str(
                    &coarse_roles,
                    allow_stop,
                    must_pick,
                    has_prior_speaker,
                    has_prior_turn_steps,
                    has_pending_handoff,
                ))
            } else {
                None
            },
            platform_mcp: None,
            interaction_handler: None,
            interaction_ctx: None,
            runtime_pool: None,
            persistent_slot_key: None,
        };
        let coarse_ctrl = TurnControl::standalone(
            format!("admin_coarse_{}_{}", room.id, hop),
            room.space_id.clone(),
        );
        let coarse_res = run_provider_turn_controlled(
            provider,
            &coarse_agent,
            room,
            &coarse_prompt,
            "",
            "",
            &[],
            30,
            Some(&coarse_ctx),
            None,
            &coarse_ctrl,
        )
        .await;

        if coarse_res.error.is_empty() || !coarse_res.text.is_empty() {
            if let Some(payload) = extract_json_object(&coarse_res.text) {
                match apply_coarse_role_decision(
                    &payload,
                    &ctx.candidates,
                    round_root_text,
                    last_speakers,
                    &prior_ctx,
                    allow_stop,
                    session_id,
                ) {
                    CoarseRoleOutcome::Handled(mut dec, detail) => {
                        ctx.trace.record(
                            "CoarseRoleRoutingRule",
                            "admin_coarse",
                            "matched",
                            detail,
                        );
                        run_admin_post_pipeline(
                            &AdminPostInput {
                                room,
                                round_root_text,
                                last_speakers,
                                prior_ctx: &prior_ctx,
                                wave_hints,
                                reroute_hints,
                                required_ids,
                                all_eligible: &ctx.all_eligible,
                                hop,
                                last_handoff_status: &last_handoff_status,
                                trace_nodes,
                                locale,
                            },
                            &mut dec,
                            &mut ctx.trace,
                        );
                        return dec;
                    }
                    CoarseRoleOutcome::Narrowed { candidates, detail } => {
                        ctx.candidates = candidates;
                        ctx.trace.record(
                            "CoarseRoleRoutingRule",
                            "admin_coarse",
                            "narrowed",
                            detail,
                        );
                    }
                    CoarseRoleOutcome::Pass(detail) => {
                        ctx.trace.record(
                            "CoarseRoleRoutingRule",
                            "admin_coarse",
                            "pass",
                            detail,
                        );
                    }
                }
            } else {
                ctx.trace.record(
                    "CoarseRoleRoutingRule",
                    "admin_coarse",
                    "pass",
                    "unparseable_coarse_json",
                );
            }
        } else {
            ctx.trace.record(
                "CoarseRoleRoutingRule",
                "admin_coarse",
                "pass",
                format!("coarse_err={}", take_chars(&coarse_res.error, 60)),
            );
        }
    }

    // Stage 2B: Fine semantic LLM member selection (runs on full pool if <= 8, or narrowed pool after Stage 2A)
    let candidates = &ctx.candidates;
    let candidate_keys: Vec<String> = candidates.iter().map(|m| m.agent.id.clone()).collect();
    let candidate_roles = collect_distinct_roles(candidates);
    let admin_local_ctx = LocalProviderContext {
        sidecar: local_ctx.sidecar.clone(),
        runtime_dir: local_ctx.runtime_dir.clone(),
        ollama_base_url: local_ctx.ollama_base_url.clone(),
        builtin_default_model: local_ctx.builtin_default_model.clone(),
        acp_agents: local_ctx.acp_agents.clone(),
        provider_configs: local_ctx.provider_configs.clone(),
        json_schema: if use_compact_schema {
            Some(admin_decision_json_schema_str(
                &candidate_keys,
                &candidate_roles,
                allow_stop,
                must_pick,
                has_prior_speaker,
                has_prior_turn_steps,
                has_pending_handoff,
            ))
        } else {
            None
        },
        platform_mcp: None,
        interaction_handler: None,
        interaction_ctx: None,
        runtime_pool: None,
        persistent_slot_key: None,
    };

    let invoke_once = |use_sid: String| {
        let candidates_ref = candidates;
        let synth_ref = &synth_agent;
        let prior_ref = &prior_ctx;
        let req_names_ref = &required_names;
        let loop_warn_ref = loop_warning.as_str();
        let ctx_ref = &admin_local_ctx;
        async move {
            let effective_sid = if can_resume_session {
                use_sid
            } else {
                String::new()
            };
            let resuming = !effective_sid.is_empty();
            let ctx_slice: &[Message] = if resuming {
                match incremental_messages {
                    Some(inc) if !inc.is_empty() => inc,
                    _ => &recent_messages[recent_messages.len().saturating_sub(6)..],
                }
            } else {
                &recent_messages[recent_messages.len().saturating_sub(14)..]
            };

            let (prompt, effective_agent) = if use_compact_schema {
                let (sys_p, usr_p) = build_compact_local_admin_prompts(
                    room,
                    candidates_ref,
                    ctx_slice,
                    last_speakers,
                    req_names_ref,
                    wave_hints,
                    reroute_hints,
                    round_speaker_counts,
                    loop_warn_ref,
                    round_root_text,
                    prior_ref,
                    hop,
                    trigger_context,
                    allow_stop,
                    locale,
                );
                let mut a = synth_ref.clone();
                a.role_prompt = sys_p;
                (usr_p, a)
            } else {
                let p = build_admin_prompt(
                    room,
                    admin_agent,
                    candidates_ref,
                    ctx_slice,
                    last_speakers,
                    req_names_ref,
                    wave_hints,
                    reroute_hints,
                    round_speaker_counts,
                    loop_warn_ref,
                    round_root_text,
                    prior_ref,
                    hop,
                    max_hops,
                    trigger_context,
                    resuming,
                    locale,
                );
                (p, synth_ref.clone())
            };
            let admin_ctrl = TurnControl::standalone(
                format!("admin_route_{}_{}", room.id, hop),
                room.space_id.clone(),
            );
            let res = run_provider_turn_controlled(
                provider,
                &effective_agent,
                room,
                &prompt,
                &effective_sid,
                "",
                &[],
                45,
                Some(ctx_ref),
                None,
                &admin_ctrl,
            )
            .await;

            if !res.error.is_empty() && res.text.is_empty() {
                return (None, res.session_id, res.error);
            }
            match extract_json_object(&res.text) {
                Some(payload) => {
                    let final_sid = if res.session_id.is_empty() {
                        effective_sid
                    } else {
                        res.session_id
                    };
                    (Some(payload), final_sid, String::new())
                }
                None => (
                    None,
                    res.session_id,
                    format!("格式无法解析: {}", take_chars(&res.text, 240)),
                ),
            }
        }
    };

    let mut decision = if !session_id.is_empty() && can_resume_session {
        let (payload_opt, new_sid, err) = invoke_once(session_id.to_string()).await;
        if let Some(payload) = payload_opt {
            parse_admin_decision(&payload, candidates, new_sid, false)
        } else {
            let (fresh_payload, fresh_sid, fresh_err) = invoke_once(String::new()).await;
            if let Some(payload) = fresh_payload {
                parse_admin_decision(&payload, candidates, fresh_sid, true)
            } else {
                AdminDecision {
                    done: true,
                    reason: if fresh_err.contains("格式无法解析") {
                        "管理员返回格式无法解析".to_string()
                    } else {
                        "管理员调用失败".to_string()
                    },
                    raw_error: if fresh_err.is_empty() { err } else { fresh_err },
                    ..Default::default()
                }
            }
        }
    } else {
        let (fresh_payload, fresh_sid, fresh_err) = invoke_once(String::new()).await;
        if let Some(payload) = fresh_payload {
            parse_admin_decision(&payload, candidates, fresh_sid, true)
        } else {
            AdminDecision {
                done: true,
                reason: if fresh_err.contains("格式无法解析") {
                    "管理员返回格式无法解析".to_string()
                } else {
                    "管理员调用失败".to_string()
                },
                raw_error: fresh_err,
                ..Default::default()
            }
        }
    };

    if decision.raw_error.is_empty() {
        let mode = if use_compact_schema { "schema" } else { "prompt" };
        let intent_tag = if !decision.declared_intent.is_empty() {
            format!(", intent={}", decision.declared_intent)
        } else {
            String::new()
        };
        ctx.trace.record(
            "LlmAdminDecisionRule",
            "admin_llm",
            "matched",
            format!(
                "provider={provider}, mode={mode}, pool={}, next=[{}], done={}, intervene={}{intent_tag}",
                candidates.len(),
                decision.next_ids.join(","),
                decision.done,
                decision.intervene
            ),
        );
    } else {
        ctx.trace.record(
            "LlmAdminDecisionRule",
            "admin_llm",
            "error",
            format!("provider={provider}, err={}", take_chars(&decision.raw_error, 80)),
        );
    }

    // Stage 3: Pure post-LLM Guard & Fallback Chain of Responsibility
    run_admin_post_pipeline(
        &AdminPostInput {
            room,
            round_root_text,
            last_speakers,
            prior_ctx: &prior_ctx,
            wave_hints,
            reroute_hints,
            required_ids,
            all_eligible: &ctx.all_eligible,
            hop,
            last_handoff_status: &last_handoff_status,
            trace_nodes,
            locale,
        },
        &mut decision,
        &mut ctx.trace,
    );

    decision
}
