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
