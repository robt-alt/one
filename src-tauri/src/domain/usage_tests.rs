use super::*;

#[test]
fn turn_usage_normalize_fills_latest_context_window_and_ratio() {
    let mut u = TurnUsage {
        provider: "agy".into(),
        model: "gemini-4-neon-xhigh".into(),
        calls: 0,
        input_tokens: 12_000,
        cache_read_tokens: 488_000,
        output_tokens: 2_500,
        ..Default::default()
    };
    u.normalize();
    assert_eq!(u.calls, 1);
    assert_eq!(u.latest_input_tokens, 12_000);
    assert_eq!(u.latest_cache_read_tokens, 488_000);
    assert_eq!(u.latest_context_tokens(), 500_000);
    assert_eq!(u.context_window, Some(1_000_000));
    assert!((u.context_usage_ratio.unwrap() - 0.5).abs() < 1e-6);
}

#[test]
fn session_usage_merges_incrementally_and_adopts_native_transcript_totals() {
    let mut sess = SessionUsage::default();
    let t1 = TurnUsage {
        provider: "claude".into(),
        model: "claude-sonnet-4-5".into(),
        calls: 2,
        latest_input_tokens: 500,
        latest_cache_read_tokens: 40_000,
        latest_output_tokens: 600,
        input_tokens: 2_000,
        cache_read_tokens: 75_000,
        output_tokens: 1_100,
        context_window: Some(200_000),
        cost_usd: Some(0.12),
        ..Default::default()
    };
    sess.merge_turn(&t1, 100.0);
    assert_eq!(sess.turns, 1);
    assert_eq!(sess.calls, 2);
    assert_eq!(sess.input_tokens, 2_000);
    assert_eq!(sess.cache_read_tokens, 75_000);
    assert_eq!(sess.output_tokens, 1_100);
    assert!((sess.cost_usd - 0.12).abs() < 1e-6);

    // Native transcript ground truth supersedes incremental count without double-counting.
    let t2 = TurnUsage {
        provider: "agy".into(),
        model: "gemini-4-neon-xhigh".into(),
        calls: 3,
        latest_input_tokens: 3_000,
        latest_cache_read_tokens: 490_000,
        latest_output_tokens: 4_000,
        input_tokens: 15_000,
        cache_read_tokens: 950_000,
        output_tokens: 4_500,
        session: Some(SessionUsage {
            model: "gemini-4-neon-xhigh".into(),
            turns: 55,
            calls: 121,
            input_tokens: 3_317_234,
            cache_read_tokens: 26_482_363,
            output_tokens: 249_437,
            context_window: Some(1_000_000),
            ..Default::default()
        }),
        ..Default::default()
    };
    sess.merge_turn(&t2, 200.0);
    assert_eq!(sess.turns, 55);
    assert_eq!(sess.calls, 121);
    assert_eq!(sess.input_tokens, 3_317_234);
    assert_eq!(sess.cache_read_tokens, 26_482_363);
    assert_eq!(sess.latest_context_tokens(), 493_000);
}

#[test]
fn infer_context_window_does_not_cap_below_actual_context() {
    let mut u = TurnUsage {
        provider: "claude".into(),
        model: "claude-sonnet-4-5".into(),
        latest_input_tokens: 5_000,
        latest_cache_read_tokens: 250_000,
        input_tokens: 5_000,
        cache_read_tokens: 250_000,
        ..Default::default()
    };
    u.normalize();
    // Actual context 255k > inferred 200k -> omit guessed window rather than showing >100%.
    assert_eq!(u.context_window, None);
}
