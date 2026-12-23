use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::collections::HashMap;
use std::io::Write;

use crate::domain::message::Message;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::shared::text::take_chars;

/// Stay comfortably inside DEFLATE's 32 KiB LZ77 sliding window so historical context
/// remains 100% referenceable when computing incremental compression novelty.
const MAX_HISTORY_WINDOW_BYTES: usize = 22_000;
const MAX_NODE_CONTENT_CHARS: usize = 4_000;
/// Minimum normalized byte length before DEFLATE ratios are statistically reliable
/// (shorter turns fall back to exact-equality detection only).
const MIN_COMPRESSION_BYTES: usize = 80;

/// Incremental compression novelty below this threshold indicates the new turn introduces
/// very little information beyond prior turns in the same topic (wheel-spinning / repetition).
pub const NOVELTY_STAGNATION_THRESHOLD: f64 = 0.36;
/// Pairwise Normalized Compression Distance (NCD) below this threshold between a member's
/// current turn and their immediately preceding turn indicates semantic stagnation.
pub const NCD_STAGNATION_THRESHOLD: f64 = 0.42;

/// High-water-mark safety fuse for a single repeated directed handoff edge `(A -> B)`,
/// preventing unbounded token burn even if two agents debate using fresh synonyms forever.
pub const EDGE_HARD_CEILING: usize = 6;
/// Multi-agent cycle (period >= 3, e.g. `A -> B -> C -> A -> B -> C`) hard ceiling.
pub const MULTI_CYCLE_HARD_REPEATS: usize = 3;

/// Compact chronological snapshot of one real collaborator turn inside the current `trace_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnTraceNode {
    pub agent_id: String,
    pub speaker_name: String,
    pub hop: i32,
    pub handoff_status: String,
    pub summary: String,
    pub content: String,
}

/// Deterministic loop / stagnation classification produced by combining
/// graph-topological cycle detection with information-theoretic compression progress.
#[derive(Debug, Clone, PartialEq)]
pub enum LoopSignal {
    /// Healthy forward progress (either acyclic pipeline or converging deep discussion).
    None,
    /// Repeated directed handoff `(from -> to)` paired with collapsed information novelty / NCD.
    StagnantPingPong {
        from_name: String,
        to_name: String,
        edge_count: usize,
        novelty: Option<f64>,
        same_speaker_ncd: Option<f64>,
    },
    /// Repeating multi-agent cycle (period >= 3) paired with stagnation or exceeding hard repeats.
    MultiAgentCycle {
        cycle_names: Vec<String>,
        period: usize,
        repeats: usize,
        stagnant: bool,
    },
    /// Extreme directed-edge safety fuse (`edge_count >= EDGE_HARD_CEILING`) to cap unbounded runs.
    EdgeSafetyFuse {
        from_name: String,
        to_name: String,
        edge_count: usize,
    },
}

impl LoopSignal {
    pub fn is_loop(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn trace_detail(&self) -> String {
        match self {
            Self::None => "none".to_string(),
            Self::StagnantPingPong {
                from_name,
                to_name,
                edge_count,
                novelty,
                same_speaker_ncd,
            } => format!(
                "stagnant_ping_pong({from_name}->{to_name} x{edge_count}, novelty={}, ncd={})",
                fmt_opt_f64(*novelty),
                fmt_opt_f64(*same_speaker_ncd)
            ),
            Self::MultiAgentCycle {
                cycle_names,
                period,
                repeats,
                stagnant,
            } => format!(
                "multi_cycle([{}], period={period}, repeats={repeats}, stagnant={stagnant})",
                cycle_names.join("->")
            ),
            Self::EdgeSafetyFuse {
                from_name,
                to_name,
                edge_count,
            } => format!("edge_safety_fuse({from_name}->{to_name} x{edge_count})"),
        }
    }

    /// Concise factual diagnostic injected into Group Admin prompt (and user notice fallback).
    pub fn format_warning(&self, locale: PromptLocale) -> String {
        match (locale, self) {
            (_, Self::None) => String::new(),
            (
                PromptLocale::ZhCn,
                Self::StagnantPingPong {
                    from_name,
                    to_name,
                    edge_count,
                    ..
                },
            ) => format!(
                "{from_name} → {to_name} 已往返第 {edge_count} 次，且本轮新增有效信息明显停滞（内容与前文高度重复），疑似陷入无效拉锯。"
            ),
            (
                PromptLocale::EnUs,
                Self::StagnantPingPong {
                    from_name,
                    to_name,
                    edge_count,
                    ..
                },
            ) => format!(
                "{from_name} -> {to_name} has repeated {edge_count} times with collapsed information novelty (high overlap with prior turns), indicating a stagnant loop."
            ),
            (
                PromptLocale::ZhCn,
                Self::MultiAgentCycle {
                    cycle_names,
                    repeats,
                    ..
                },
            ) => format!(
                "检测到多人闭环转圈（{}），已连续重复 {repeats} 轮且未收敛。",
                cycle_names.join(" → ")
            ),
            (
                PromptLocale::EnUs,
                Self::MultiAgentCycle {
                    cycle_names,
                    repeats,
                    ..
                },
            ) => format!(
                "Multi-agent cycle detected ({}) repeated {repeats} times without converging.",
                cycle_names.join(" -> ")
            ),
            (
                PromptLocale::ZhCn,
                Self::EdgeSafetyFuse {
                    from_name,
                    to_name,
                    edge_count,
                },
            ) => format!(
                "{from_name} → {to_name} 单向往返已达 {edge_count} 轮安全阈值，建议先向用户汇报当前分歧并确认是否继续。"
            ),
            (
                PromptLocale::EnUs,
                Self::EdgeSafetyFuse {
                    from_name,
                    to_name,
                    edge_count,
                },
            ) => format!(
                "{from_name} -> {to_name} reached the {edge_count}-round safety ceiling; pause and ask the user whether to continue."
            ),
        }
    }
}

/// Full diagnostic output returned by [`assess_relay_loop`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoopAssessment {
    pub signal: LoopSignal,
    pub max_active_edge_count: usize,
    pub latest_novelty: Option<f64>,
    pub same_speaker_ncd: Option<f64>,
}

impl Default for LoopAssessment {
    fn default() -> Self {
        Self {
            signal: LoopSignal::None,
            max_active_edge_count: 0,
            latest_novelty: None,
            same_speaker_ncd: None,
        }
    }
}

fn fmt_opt_f64(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{x:.2}"),
        None => "n/a".to_string(),
    }
}

/// Extract clean chronological collaborator turn nodes from `topic_repo.get_topic_messages`.
pub fn extract_trace_nodes(topic_messages: &[Message], admin_agent_id: &str) -> Vec<TurnTraceNode> {
    let admin_id = admin_agent_id.trim();
    let mut nodes = Vec::new();
    let mut fallback_hop = 0i32;

    for m in topic_messages {
        if m.sender_type != "agent" {
            continue;
        }
        if !admin_id.is_empty() && m.sender_id == admin_id {
            continue;
        }
        let skip = m
            .meta
            .get("is_reroute")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || m.meta
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            || m.meta
                .get("is_admin_intervention")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            || m.meta
                .get("is_admin_decision")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        if skip {
            continue;
        }

        let hop = m
            .meta
            .get("hop")
            .and_then(|v| v.as_i64())
            .map(|h| h as i32)
            .filter(|&h| h > 0)
            .unwrap_or_else(|| {
                fallback_hop += 1;
                fallback_hop
            });
        if hop > fallback_hop {
            fallback_hop = hop;
        }
        let handoff_status = m
            .meta
            .get("handoff_status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let summary = m
            .meta
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let speaker_name = if m.sender_name.trim().is_empty() {
            m.sender_id.clone()
        } else {
            m.sender_name.trim().to_string()
        };

        nodes.push(TurnTraceNode {
            agent_id: m.sender_id.clone(),
            speaker_name,
            hop,
            handoff_status,
            summary,
            content: take_chars(m.content.trim(), MAX_NODE_CONTENT_CHARS),
        });
    }

    nodes
}

fn normalize_for_compression(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn utf8_tail_slice(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// Raw DEFLATE compressed byte length (no gzip/zlib header overhead) using `flate2`.
pub fn deflate_len(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let mut encoder = DeflateEncoder::new(Vec::with_capacity(bytes.len() / 2 + 16), Compression::default());
    let _ = encoder.write_all(bytes);
    encoder.finish().map(|v| v.len()).unwrap_or(bytes.len())
}

/// Incremental compression novelty of `new_text` conditioned on `prior_history`:
/// `novelty(x | H) = (C(H || "\n" || x) - C(H)) / C(x) in [0.0, 1.0]`.
/// Near 0 means `x` is almost entirely compressible from `H` (redundant/stagnant);
/// near 1 means `x` brings genuinely fresh information.
pub fn compression_novelty(new_text: &str, prior_history: &str) -> Option<f64> {
    let x = normalize_for_compression(new_text);
    if x.len() < MIN_COMPRESSION_BYTES {
        return None;
    }
    let h_full = normalize_for_compression(prior_history);
    if h_full.is_empty() {
        return Some(1.0);
    }
    let h = utf8_tail_slice(&h_full, MAX_HISTORY_WINDOW_BYTES);
    let c_x = deflate_len(x.as_bytes());
    if c_x == 0 {
        return None;
    }
    let c_h = deflate_len(h.as_bytes());
    let mut combined = Vec::with_capacity(h.len() + 1 + x.len());
    combined.extend_from_slice(h.as_bytes());
    combined.push(b'\n');
    combined.extend_from_slice(x.as_bytes());
    let c_hx = deflate_len(&combined);
    let delta = c_hx.saturating_sub(c_h) as f64;
    Some((delta / c_x as f64).clamp(0.0, 1.0))
}

/// Symmetric Normalized Compression Distance (Cilibrasi & Vitányi):
/// `NCD(x, y) = (min(C(x||y), C(y||x)) - min(C(x), C(y))) / max(C(x), C(y)) in [0.0, 1.0]`.
/// Near 0 means two turns carry virtually identical information; near 1 means maximally distinct.
pub fn normalized_compression_distance(a: &str, b: &str) -> Option<f64> {
    let na = normalize_for_compression(a);
    let nb = normalize_for_compression(b);
    if na.is_empty() || nb.is_empty() {
        return None;
    }
    if na == nb {
        return Some(0.0);
    }
    if na.len() < MIN_COMPRESSION_BYTES || nb.len() < MIN_COMPRESSION_BYTES {
        return None;
    }
    let ca = deflate_len(na.as_bytes());
    let cb = deflate_len(nb.as_bytes());
    let max_c = ca.max(cb);
    if max_c == 0 {
        return None;
    }
    let min_c = ca.min(cb);

    let mut ab = Vec::with_capacity(na.len() + 1 + nb.len());
    ab.extend_from_slice(na.as_bytes());
    ab.push(b'\n');
    ab.extend_from_slice(nb.as_bytes());
    let cab = deflate_len(&ab);

    let mut ba = Vec::with_capacity(nb.len() + 1 + na.len());
    ba.extend_from_slice(nb.as_bytes());
    ba.push(b'\n');
    ba.extend_from_slice(na.as_bytes());
    let cba = deflate_len(&ba);

    let c_both = cab.min(cba);
    Some((c_both.saturating_sub(min_c) as f64 / max_c as f64).clamp(0.0, 1.0))
}

fn group_into_waves(nodes: &[TurnTraceNode]) -> Vec<(i32, Vec<&TurnTraceNode>)> {
    let mut waves: Vec<(i32, Vec<&TurnTraceNode>)> = Vec::new();
    for node in nodes {
        if let Some((last_hop, members)) = waves.last_mut() {
            if *last_hop == node.hop {
                members.push(node);
                continue;
            }
        }
        waves.push((node.hop, vec![node]));
    }
    waves
}

fn canonical_wave_key(ids: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = ids.iter().map(|s| (*s).to_string()).collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Detect repeating suffix cycles of period >= 3 in a wave-key sequence (e.g. `A -> B -> C -> A -> B -> C`).
/// Returns `(period, consecutive_repeats, cycle_wave_keys)` for the strongest matching suffix cycle.
fn detect_suffix_cycle(seq: &[Vec<String>]) -> Option<(usize, usize, Vec<Vec<String>>)> {
    let n = seq.len();
    if n < 6 {
        return None;
    }
    let max_period = (n / 2).min(6);
    for period in 3..=max_period {
        let pattern = &seq[n - period..n];
        // Ignore degenerate single-speaker pattern (already handled by directed edge tracking).
        let distinct_waves: std::collections::HashSet<&Vec<String>> = pattern.iter().collect();
        if distinct_waves.len() < 3 {
            continue;
        }
        let mut repeats = 1usize;
        while n >= (repeats + 1) * period {
            let start = n - (repeats + 1) * period;
            let end = n - repeats * period;
            if &seq[start..end] == pattern {
                repeats += 1;
            } else {
                break;
            }
        }
        if repeats >= 2 {
            return Some((period, repeats, pattern.to_vec()));
        }
    }
    None
}

/// Evaluate the current topic trace + proposed next targets using:
/// 1. Wave-grouped directed handoff edge frequencies (zero false edges across parallel siblings),
/// 2. Arbitrary-period multi-agent suffix cycle detection (period >= 3),
/// 3. Information-theoretic DEFLATE compression novelty & same-speaker NCD stagnation metrics.
///
/// Only flags a loop when:
/// - A directed edge hits the extreme `EDGE_HARD_CEILING` safety fuse, OR
/// - A multi-agent cycle repeats >= `MULTI_CYCLE_HARD_REPEATS`, OR
/// - A topological cycle (`edge_count >= 2` or multi-agent `repeats >= 2`) co-occurs with
///   collapsed information progress (`novelty < threshold` or `ncd < threshold`).
pub fn assess_relay_loop(
    nodes: &[TurnTraceNode],
    next_target_ids: &[String],
    member_names: &HashMap<String, String>,
) -> LoopAssessment {
    if nodes.is_empty() {
        return LoopAssessment::default();
    }

    let waves = group_into_waves(nodes);
    let mut name_map: HashMap<String, String> = member_names.clone();
    for node in nodes {
        name_map
            .entry(node.agent_id.clone())
            .or_insert_with(|| node.speaker_name.clone());
    }
    let display_of = |id: &str| -> String {
        name_map
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };

    // 1. Count directed handoff edges across adjacent waves.
    let mut edge_counts: HashMap<(String, String), usize> = HashMap::new();
    for pair in waves.windows(2) {
        let prev_wave = &pair[0].1;
        let curr_wave = &pair[1].1;
        for u in prev_wave {
            for v in curr_wave {
                if u.agent_id != v.agent_id {
                    *edge_counts
                        .entry((u.agent_id.clone(), v.agent_id.clone()))
                        .or_insert(0) += 1;
                }
            }
        }
    }

    let last_wave = &waves.last().unwrap().1;
    let mut active_edges: Vec<(String, String, usize)> = Vec::new();
    if !next_target_ids.is_empty() {
        for u in last_wave {
            for target_id in next_target_ids {
                if &u.agent_id != target_id {
                    let next_cnt = edge_counts
                        .get(&(u.agent_id.clone(), target_id.clone()))
                        .copied()
                        .unwrap_or(0)
                        + 1;
                    active_edges.push((u.agent_id.clone(), target_id.clone(), next_cnt));
                }
            }
        }
    } else if waves.len() >= 2 {
        let prev_wave = &waves[waves.len() - 2].1;
        for u in prev_wave {
            for v in last_wave {
                if u.agent_id != v.agent_id {
                    let cnt = edge_counts
                        .get(&(u.agent_id.clone(), v.agent_id.clone()))
                        .copied()
                        .unwrap_or(0);
                    active_edges.push((u.agent_id.clone(), v.agent_id.clone(), cnt));
                }
            }
        }
    }

    let strongest_edge = active_edges
        .iter()
        .max_by_key(|(_, _, cnt)| *cnt)
        .cloned();
    let max_active_edge_count = strongest_edge.as_ref().map(|(_, _, c)| *c).unwrap_or(0);

    // 2. Compute information-theoretic progress on the latest wave's turns.
    let prior_end = nodes.len().saturating_sub(last_wave.len());
    let prior_nodes = &nodes[..prior_end];
    let prior_history_text = prior_nodes
        .iter()
        .map(|n| n.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let mut min_novelty: Option<f64> = None;
    let mut min_same_ncd: Option<f64> = None;
    let mut stagnant = false;

    for cur in last_wave {
        let nov = compression_novelty(&cur.content, &prior_history_text);
        if let Some(nv) = nov {
            min_novelty = Some(min_novelty.map_or(nv, |old| old.min(nv)));
            if nv < NOVELTY_STAGNATION_THRESHOLD {
                stagnant = true;
            }
        }
        if let Some(prev_same) = prior_nodes
            .iter()
            .rev()
            .find(|p| p.agent_id == cur.agent_id)
        {
            let ncd = normalized_compression_distance(&cur.content, &prev_same.content);
            if let Some(d) = ncd {
                min_same_ncd = Some(min_same_ncd.map_or(d, |old| old.min(d)));
                if d < NCD_STAGNATION_THRESHOLD {
                    stagnant = true;
                }
            }
        }
    }

    // 3. Check hard directed-edge safety fuse first (extreme ceiling).
    if let Some((ref from_id, ref to_id, cnt)) = strongest_edge {
        if cnt >= EDGE_HARD_CEILING {
            return LoopAssessment {
                signal: LoopSignal::EdgeSafetyFuse {
                    from_name: display_of(from_id),
                    to_name: display_of(to_id),
                    edge_count: cnt,
                },
                max_active_edge_count,
                latest_novelty: min_novelty,
                same_speaker_ncd: min_same_ncd,
            };
        }
    }

    // 4. Multi-agent cycle detection (period >= 3) BEFORE pairwise ping-pong so a 3+ agent ring
    //    like `A -> B -> C -> A -> B -> C` surfaces the full ring rather than a single edge.
    let mut wave_seq: Vec<Vec<String>> = waves
        .iter()
        .map(|(_, ms)| {
            let ids: Vec<&str> = ms.iter().map(|n| n.agent_id.as_str()).collect();
            canonical_wave_key(&ids)
        })
        .collect();
    if !next_target_ids.is_empty() {
        let next_refs: Vec<&str> = next_target_ids.iter().map(String::as_str).collect();
        wave_seq.push(canonical_wave_key(&next_refs));
    }
    if let Some((period, repeats, pattern)) = detect_suffix_cycle(&wave_seq) {
        if stagnant || repeats >= MULTI_CYCLE_HARD_REPEATS {
            let cycle_names: Vec<String> = pattern
                .iter()
                .map(|ids| {
                    ids.iter()
                        .map(|id| display_of(id))
                        .collect::<Vec<_>>()
                        .join("+")
                })
                .collect();
            return LoopAssessment {
                signal: LoopSignal::MultiAgentCycle {
                    cycle_names,
                    period,
                    repeats,
                    stagnant,
                },
                max_active_edge_count,
                latest_novelty: min_novelty,
                same_speaker_ncd: min_same_ncd,
            };
        }
    }

    // 5. Conjunction: Repeated directed edge (>= 2) AND information stagnation.
    if let Some((ref from_id, ref to_id, cnt)) = strongest_edge {
        if cnt >= 2 && stagnant {
            return LoopAssessment {
                signal: LoopSignal::StagnantPingPong {
                    from_name: display_of(from_id),
                    to_name: display_of(to_id),
                    edge_count: cnt,
                    novelty: min_novelty,
                    same_speaker_ncd: min_same_ncd,
                },
                max_active_edge_count,
                latest_novelty: min_novelty,
                same_speaker_ncd: min_same_ncd,
            };
        }
    }

    LoopAssessment {
        signal: LoopSignal::None,
        max_active_edge_count,
        latest_novelty: min_novelty,
        same_speaker_ncd: min_same_ncd,
    }
}
