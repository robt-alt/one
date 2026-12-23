//! Deterministic, zero-dependency mathematical scoring & budget-packing engine for group chat memory.
//!
//! Combines four battle-tested cognitive & information-retrieval algorithms:
//! 1. **FSRS Power-Law Retrievability × Milestone Step Decay** (with ACT-R access reinforcement):
//!    `R_i = gamma^(delta_m) * (1 + elapsed_hours / (9 * S_eff))^-1`
//! 2. **Lexical Relevance / SQLite FTS5 Okapi BM25** rank lift via bounded **RRF** (`k = 60`).
//! 3. **Maximal Marginal Relevance (MMR, `lambda = 0.75`)** using character-bigram + code-token
//!    Jaccard similarity to eliminate redundant chatter under a fixed character budget.
//! 4. **Tiered Resolution Packing**: Pinned -> DetailedMinute -> CompactLine -> Cold (0 bytes),
//!    emitting a structured `MemorySelectionTrace` for observability.

use std::collections::{HashMap, HashSet};

/// Step-decay factor per crossed milestone (`gamma^delta_m`).
pub const MILESTONE_DECAY_GAMMA: f64 = 0.25;
/// Standard Reciprocal Rank Fusion smoothing constant (Cormack et al., SIGIR 2009).
pub const RRF_K: f64 = 60.0;
/// Maximum lift contributed by lexical/BM25 recall onto `(1 - R_i)`.
pub const LEXICAL_RECALL_WEIGHT: f64 = 0.72;
/// Default MMR trade-off between relevance (`lambda`) and diversity (`1 - lambda`).
pub const DEFAULT_MMR_LAMBDA: f64 = 0.75;
/// Score threshold at or above which an item renders as a detailed meeting minute.
pub const DETAILED_MINUTE_THRESHOLD: f64 = 0.45;
/// Score threshold below which a non-pinned item drops to cold archive (0 bytes in prompt).
pub const COLD_ARCHIVE_THRESHOLD: f64 = 0.12;
/// Minimum in-memory bigram strength required to lift a non-BM25 item (suppresses single-bigram noise).
const NON_BM25_LEXICAL_FLOOR: f64 = 0.15;

/// Structural signal class determining FSRS baseline stability `S` (in hours).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySignalKind {
    /// Short acknowledgements / greetings ("好的", "收到", "ok").
    Chatter,
    /// Ordinary discussion messages.
    Normal,
    /// Messages carrying project docs, citations, attachments, or explicit summaries.
    ArtifactOrDoc,
    /// High-value review critiques (`BLOCK` / `APPROVED`), rework, or Workbench deliveries.
    CritiqueOrDelivery,
    /// Stage reports and closed milestone summaries.
    EpisodicRecord,
    /// Approved project/global experience rules (exempt from time forgetting).
    RuleOrExperience,
}

impl MemorySignalKind {
    /// Baseline FSRS stability `S` in hours.
    pub fn base_stability_hours(self) -> f64 {
        match self {
            Self::Chatter => 1.0,
            Self::Normal => 8.0,
            Self::ArtifactOrDoc => 24.0,
            Self::CritiqueOrDelivery => 48.0,
            Self::EpisodicRecord => 168.0,
            Self::RuleOrExperience => f64::INFINITY,
        }
    }
}

/// Resolution tier assigned to a candidate after scoring and MMR budget packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryTier {
    /// Verbatim triggering context — always kept intact.
    Pinned,
    /// High-priority unread/recalled item — rendered as detailed meeting minute (or short verbatim).
    DetailedMinute,
    /// Medium-priority background item — rendered as a 1-line index entry.
    CompactLine,
    /// Below threshold or excluded by budget — omitted from prompt (retrievable via MCP FTS5/range).
    Cold,
}

/// Input candidate fed into the mathematical memory scorer.
#[derive(Debug, Clone)]
pub struct MemoryCandidate {
    pub id: i64,
    pub text_for_similarity: String,
    pub detailed_chars: usize,
    pub compact_chars: usize,
    pub elapsed_hours: f64,
    pub milestone_delta: u32,
    pub signal: MemorySignalKind,
    pub access_count: u32,
    pub pinned: bool,
    /// Optional 1-based rank returned by SQLite FTS5 `bm25()` (lower = stronger match).
    pub bm25_rank: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScoredDecision {
    pub id: i64,
    pub tier: MemoryTier,
    pub retention: f64,
    pub lexical_lift: f64,
    pub final_score: f64,
}

/// Compact observability trace mirroring `RoutingTrace`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemorySelectionTrace {
    pub total_candidates: usize,
    pub pinned_count: usize,
    pub detailed_count: usize,
    pub compact_count: usize,
    pub cold_count: usize,
    pub budget_used_chars: usize,
    pub budget_limit_chars: usize,
}

impl MemorySelectionTrace {
    pub fn format_log(&self, room_id: &str, agent_id: &str, milestone_seq: u32) -> String {
        format!(
            "[memory:score] room={} agent={} m=M{} candidates={} -> pin={} minutes={} compact={} cold={} chars={}/{}",
            room_id,
            agent_id,
            milestone_seq,
            self.total_candidates,
            self.pinned_count,
            self.detailed_count,
            self.compact_count,
            self.cold_count,
            self.budget_used_chars,
            self.budget_limit_chars
        )
    }
}

#[derive(Debug, Clone)]
pub struct MemorySelectionPlan {
    pub decisions: Vec<ScoredDecision>,
    pub trace: MemorySelectionTrace,
}

impl MemorySelectionPlan {
    pub fn tier_map(&self) -> HashMap<i64, MemoryTier> {
        self.decisions.iter().map(|d| (d.id, d.tier)).collect()
    }
}

/// Compute FSRS power-law retrievability multiplied by milestone step decay,
/// incorporating ACT-R logarithmic reinforcement from repeated references/recalls.
pub fn fsrs_milestone_retention(
    elapsed_hours: f64,
    signal: MemorySignalKind,
    milestone_delta: u32,
    access_count: u32,
) -> f64 {
    let base_s = signal.base_stability_hours();
    if !base_s.is_finite() {
        return 1.0;
    }
    let reinforce = 1.0 + 0.35 * (1.0 + access_count as f64).ln();
    let eff_s = (base_s * reinforce).max(0.25);
    let t = elapsed_hours.max(0.0);
    let retrievability = 1.0 / (1.0 + t / (9.0 * eff_s));
    let milestone_factor = MILESTONE_DECAY_GAMMA.powi(milestone_delta.min(12) as i32);
    (milestone_factor * retrievability).clamp(0.0, 1.0)
}

/// Detect pure low-information chatter/acknowledgement messages.
pub fn is_chatter_message(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let clean: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && !"。，！!？?.,~～…".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase();
    if clean.is_empty() {
        return true;
    }
    matches!(
        clean.as_str(),
        "好" | "好的"
            | "好滴"
            | "行"
            | "可以"
            | "收到"
            | "明白"
            | "了解"
            | "嗯"
            | "嗯嗯"
            | "谢谢"
            | "感谢"
            | "继续"
            | "ok"
            | "okay"
            | "yes"
            | "gotit"
            | "thanks"
            | "thx"
            | "lgtm"
            | "sure"
            | "go"
    )
}

/// Extract deterministic mixed-language tokens for Chinese bigrams + ASCII/code identifiers.
/// Shared by MMR deduplication, Stage Report pre-check, and Experience deduplication.
pub fn extract_similarity_tokens(text: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();
    let mut ascii_buf = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut HashSet<String>| {
        if buf.len() >= 2 {
            out.insert(buf.clone());
        }
        buf.clear();
    };

    let flush_cjk = |run: &mut Vec<char>, out: &mut HashSet<String>| {
        if run.len() == 1 {
            out.insert(run[0].to_string());
        } else if run.len() >= 2 {
            for win in run.windows(2) {
                let mut bi = String::with_capacity(6);
                bi.push(win[0]);
                bi.push(win[1]);
                out.insert(bi);
            }
        }
        run.clear();
    };

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            flush_cjk(&mut cjk_run, &mut tokens);
            ascii_buf.push(ch.to_ascii_lowercase());
        } else if is_cjk(ch) {
            flush_ascii(&mut ascii_buf, &mut tokens);
            cjk_run.push(ch);
        } else {
            flush_ascii(&mut ascii_buf, &mut tokens);
            flush_cjk(&mut cjk_run, &mut tokens);
        }
    }
    flush_ascii(&mut ascii_buf, &mut tokens);
    flush_cjk(&mut cjk_run, &mut tokens);
    tokens
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF
    )
}

/// Symmetric Jaccard similarity over mixed CJK-bigram + ASCII/code tokens in `[0.0, 1.0]`.
pub fn bigram_jaccard(a: &str, b: &str) -> f64 {
    let ta = extract_similarity_tokens(a);
    let tb = extract_similarity_tokens(b);
    token_set_jaccard(&ta, &tb)
}

pub fn token_set_jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// Query-focused overlap in `[0.0, 1.0]` (recall-weighted so short focused queries match longer items).
pub fn query_lexical_strength(query_tokens: &HashSet<String>, cand_tokens: &HashSet<String>) -> f64 {
    if query_tokens.is_empty() || cand_tokens.is_empty() {
        return 0.0;
    }
    let hits = query_tokens.intersection(cand_tokens).count();
    if hits == 0 {
        return 0.0;
    }
    let recall = hits as f64 / query_tokens.len() as f64;
    let jaccard = token_set_jaccard(query_tokens, cand_tokens);
    (0.75 * recall + 0.25 * jaccard).clamp(0.0, 1.0)
}

/// Score all candidates with FSRS×Milestone + RRF lexical recall, then pack under `budget_chars`
/// using Maximal Marginal Relevance (MMR) to suppress redundant duplicates.
pub fn rank_and_pack_mmr(
    candidates: &[MemoryCandidate],
    query: &str,
    budget_chars: usize,
    lambda: f64,
) -> MemorySelectionPlan {
    let query_tokens = extract_similarity_tokens(query);
    let token_sets: Vec<HashSet<String>> = candidates
        .iter()
        .map(|c| extract_similarity_tokens(&c.text_for_similarity))
        .collect();

    // 1. Compute in-memory lexical overlap strengths and derive lexical rank for items without FTS5 rank.
    let raw_lex: Vec<f64> = candidates
        .iter()
        .enumerate()
        .map(|(idx, c)| {
            let local_strength = query_lexical_strength(&query_tokens, &token_sets[idx]);
            if c.bm25_rank.is_some() {
                // FTS5 Okapi BM25 already verified IDF-weighted keyword match; blend a strong base
                // so conversational wrapper words in the user's prompt don't suppress old-milestone recall.
                (0.70 + 0.30 * local_strength).clamp(0.0, 1.0)
            } else if local_strength >= NON_BM25_LEXICAL_FLOOR {
                local_strength
            } else {
                0.0
            }
        })
        .collect();

    let mut lex_indices: Vec<usize> = (0..candidates.len())
        .filter(|&i| !candidates[i].pinned && (candidates[i].bm25_rank.is_some() || raw_lex[i] > 0.0))
        .collect();
    lex_indices.sort_by(|&a, &b| {
        match (candidates[a].bm25_rank, candidates[b].bm25_rank) {
            (Some(ra), Some(rb)) => ra.cmp(&rb),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => raw_lex[b]
                .partial_cmp(&raw_lex[a])
                .unwrap_or(std::cmp::Ordering::Equal),
        }
    });
    let mut derived_lex_rank: HashMap<usize, usize> = HashMap::new();
    for (pos, idx) in lex_indices.into_iter().enumerate() {
        let rank = candidates[idx].bm25_rank.unwrap_or(pos + 1).max(1);
        derived_lex_rank.insert(idx, rank);
    }

    // 2. Compute calibrated score per candidate:
    //    `final_score = clamp(R_i + (1 - R_i) * LEXICAL_RECALL_WEIGHT * rrf_lex_lift, 0, 1)`
    let mut retentions = vec![0.0_f64; candidates.len()];
    let mut lex_lifts = vec![0.0_f64; candidates.len()];
    let mut final_scores = vec![0.0_f64; candidates.len()];

    for (i, c) in candidates.iter().enumerate() {
        if c.pinned {
            retentions[i] = 1.0;
            final_scores[i] = 1.0;
            continue;
        }
        let r = fsrs_milestone_retention(c.elapsed_hours, c.signal, c.milestone_delta, c.access_count);
        let lift = if let Some(&rank) = derived_lex_rank.get(&i) {
            // Bounded RRF rank decay: rank 1 -> 1.0, higher ranks decay via (K + 1) / (K + rank).
            let rrf_factor = (RRF_K + 1.0) / (RRF_K + rank as f64);
            (rrf_factor * raw_lex[i]).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let score = (r + (1.0 - r) * LEXICAL_RECALL_WEIGHT * lift).clamp(0.0, 1.0);
        retentions[i] = r;
        lex_lifts[i] = lift;
        final_scores[i] = score;
    }

    // 3. Greedy MMR selection under `budget_chars` for non-pinned items.
    let mut assigned_tier = vec![MemoryTier::Cold; candidates.len()];
    let mut remaining: Vec<usize> = Vec::new();
    let mut pinned_count = 0usize;

    for (i, c) in candidates.iter().enumerate() {
        if c.pinned {
            assigned_tier[i] = MemoryTier::Pinned;
            pinned_count += 1;
        } else if final_scores[i] >= COLD_ARCHIVE_THRESHOLD {
            remaining.push(i);
        }
    }

    let mut selected_indices: Vec<usize> = Vec::new();
    let mut budget_used = 0usize;
    let lambda = lambda.clamp(0.0, 1.0);

    while !remaining.is_empty() && budget_used < budget_chars {
        let mut best_pos: Option<usize> = None;
        let mut best_mmr = f64::NEG_INFINITY;

        for (pos, &idx) in remaining.iter().enumerate() {
            let max_sim = selected_indices
                .iter()
                .map(|&sel| token_set_jaccard(&token_sets[idx], &token_sets[sel]))
                .fold(0.0_f64, f64::max);
            let mmr = lambda * final_scores[idx] - (1.0 - lambda) * max_sim;
            if mmr > best_mmr {
                best_mmr = mmr;
                best_pos = Some(pos);
            }
        }

        let Some(pos) = best_pos else {
            break;
        };
        let idx = remaining.remove(pos);
        let cand = &candidates[idx];

        let preferred_tier = if final_scores[idx] >= DETAILED_MINUTE_THRESHOLD {
            MemoryTier::DetailedMinute
        } else {
            MemoryTier::CompactLine
        };

        let chosen = match preferred_tier {
            MemoryTier::DetailedMinute => {
                if budget_used + cand.detailed_chars <= budget_chars {
                    Some((MemoryTier::DetailedMinute, cand.detailed_chars))
                } else if budget_used + cand.compact_chars <= budget_chars {
                    Some((MemoryTier::CompactLine, cand.compact_chars))
                } else {
                    None
                }
            }
            MemoryTier::CompactLine => {
                if budget_used + cand.compact_chars <= budget_chars {
                    Some((MemoryTier::CompactLine, cand.compact_chars))
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some((tier, cost)) = chosen {
            assigned_tier[idx] = tier;
            budget_used += cost;
            selected_indices.push(idx);
        }
    }

    let mut detailed_count = 0usize;
    let mut compact_count = 0usize;
    let mut cold_count = 0usize;
    let mut decisions = Vec::with_capacity(candidates.len());
    for (i, c) in candidates.iter().enumerate() {
        match assigned_tier[i] {
            MemoryTier::Pinned => {}
            MemoryTier::DetailedMinute => detailed_count += 1,
            MemoryTier::CompactLine => compact_count += 1,
            MemoryTier::Cold => cold_count += 1,
        }
        decisions.push(ScoredDecision {
            id: c.id,
            tier: assigned_tier[i],
            retention: retentions[i],
            lexical_lift: lex_lifts[i],
            final_score: final_scores[i],
        });
    }

    MemorySelectionPlan {
        decisions,
        trace: MemorySelectionTrace {
            total_candidates: candidates.len(),
            pinned_count,
            detailed_count,
            compact_count,
            cold_count,
            budget_used_chars: budget_used,
            budget_limit_chars: budget_chars,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fsrs_and_milestone_decay_separate_current_vs_old_phases() {
        // Fresh message in current milestone -> high retention
        let fresh = fsrs_milestone_retention(0.5, MemorySignalKind::Normal, 0, 0);
        assert!(fresh > 0.95, "fresh={fresh}");

        // Same age message but 1 milestone ago -> stepped down by gamma=0.25
        let m1 = fsrs_milestone_retention(0.5, MemorySignalKind::Normal, 1, 0);
        assert!(m1 < 0.26 && m1 > 0.20, "m1={m1}");

        // 2 milestones ago -> <= 0.0625 (cold archive territory)
        let m2 = fsrs_milestone_retention(0.5, MemorySignalKind::Normal, 2, 0);
        assert!(m2 < COLD_ARCHIVE_THRESHOLD, "m2={m2}");

        // Critique/delivery decays much slower than chatter
        let chatter_12h = fsrs_milestone_retention(12.0, MemorySignalKind::Chatter, 0, 0);
        let critique_12h = fsrs_milestone_retention(12.0, MemorySignalKind::CritiqueOrDelivery, 0, 0);
        assert!(critique_12h > chatter_12h * 2.0);

        // Repeated access reinforces stability (ACT-R effect)
        let base = fsrs_milestone_retention(72.0, MemorySignalKind::Normal, 0, 0);
        let reinforced = fsrs_milestone_retention(72.0, MemorySignalKind::Normal, 0, 5);
        assert!(reinforced > base);
    }

    #[test]
    fn bm25_rrf_recalls_old_milestone_item_when_query_matches() {
        let candidates = vec![
            MemoryCandidate {
                id: 1,
                text_for_similarity: "M0 敲定 token-meter 流式代理超时重连策略".to_string(),
                detailed_chars: 120,
                compact_chars: 40,
                elapsed_hours: 120.0,
                milestone_delta: 2,
                signal: MemorySignalKind::CritiqueOrDelivery,
                access_count: 0,
                pinned: false,
                bm25_rank: Some(1),
            },
            MemoryCandidate {
                id: 2,
                text_for_similarity: "M0 随便聊了一下界面按钮圆角颜色".to_string(),
                detailed_chars: 120,
                compact_chars: 40,
                elapsed_hours: 120.0,
                milestone_delta: 2,
                signal: MemorySignalKind::Normal,
                access_count: 0,
                pinned: false,
                bm25_rank: None,
            },
        ];

        let plan = rank_and_pack_mmr(
            &candidates,
            "复用一下之前 token-meter 流式代理超时重连逻辑",
            1000,
            DEFAULT_MMR_LAMBDA,
        );
        let tiers = plan.tier_map();
        assert_eq!(tiers[&1], MemoryTier::DetailedMinute);
        assert_eq!(tiers[&2], MemoryTier::Cold);
    }

    #[test]
    fn mmr_suppresses_redundant_duplicates_under_tight_budget() {
        let candidates = vec![
            MemoryCandidate {
                id: 10,
                text_for_similarity: "登录接口采用 JWT 与 Refresh Token 单次轮换防重放方案".to_string(),
                detailed_chars: 120,
                compact_chars: 50,
                elapsed_hours: 1.0,
                milestone_delta: 0,
                signal: MemorySignalKind::ArtifactOrDoc,
                access_count: 0,
                pinned: false,
                bm25_rank: None,
            },
            MemoryCandidate {
                id: 11,
                text_for_similarity: "同意登录接口采用 JWT 与 Refresh Token 单次轮换防重放方案".to_string(),
                detailed_chars: 120,
                compact_chars: 50,
                elapsed_hours: 0.9,
                milestone_delta: 0,
                signal: MemorySignalKind::Normal,
                access_count: 0,
                pinned: false,
                bm25_rank: None,
            },
            MemoryCandidate {
                id: 12,
                text_for_similarity: "数据库采用 SQLite WAL 模式并增加 FTS5 trigram 全文索引".to_string(),
                detailed_chars: 120,
                compact_chars: 50,
                elapsed_hours: 1.2,
                milestone_delta: 0,
                signal: MemorySignalKind::ArtifactOrDoc,
                access_count: 0,
                pinned: false,
                bm25_rank: None,
            },
        ];

        // Tight budget fits only 2 detailed items (240 chars): MMR must pick #10 and #12, skipping near-duplicate #11.
        let plan = rank_and_pack_mmr(&candidates, "", 240, DEFAULT_MMR_LAMBDA);
        let tiers = plan.tier_map();
        assert_eq!(tiers[&10], MemoryTier::DetailedMinute);
        assert_eq!(tiers[&12], MemoryTier::DetailedMinute);
        assert_eq!(tiers[&11], MemoryTier::Cold);
    }
}
