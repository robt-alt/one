use super::*;
use std::io::Write;

use crate::shared::id::uid;

#[test]
fn parses_agy_transcript_per_turn_and_session_totals() {
    let path = std::env::temp_dir().join(format!("one_agy_usage_{}.jsonl", uid("tst")));
    let mut f = File::create(&path).unwrap();
    writeln!(f, r#"{{"type":"USER_INPUT","content":"turn 1"}}"#).unwrap();
    writeln!(
        f,
        r#"{{"type":"PLANNER_RESPONSE","model":"gemini-4-neon-xhigh","input_tokens":20000,"cache_read_tokens":0,"output_tokens":500}}"#
    )
    .unwrap();
    writeln!(f, r#"{{"type":"USER_INPUT","content":"turn 2"}}"#).unwrap();
    writeln!(
        f,
        r#"{{"type":"PLANNER_RESPONSE","model":"gemini-4-neon-xhigh","input_tokens":3000,"cache_read_tokens":20500,"output_tokens":200}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"type":"PLANNER_RESPONSE","model":"gemini-4-neon-xhigh","input_tokens":1500,"cache_read_tokens":23700,"output_tokens":800}}"#
    )
    .unwrap();

    let u = parse_agy_transcript_file(&path).expect("agy usage");
    let _ = std::fs::remove_file(&path);

    assert_eq!(u.calls, 2);
    assert_eq!(u.input_tokens, 4_500);
    assert_eq!(u.cache_read_tokens, 44_200);
    assert_eq!(u.output_tokens, 1_000);
    assert_eq!(u.latest_input_tokens, 1_500);
    assert_eq!(u.latest_cache_read_tokens, 23_700);
    assert_eq!(u.latest_output_tokens, 800);
    assert_eq!(u.context_window, Some(1_000_000));

    let sess = u.session.expect("session totals");
    assert_eq!(sess.turns, 2);
    assert_eq!(sess.calls, 3);
    assert_eq!(sess.input_tokens, 24_500);
    assert_eq!(sess.cache_read_tokens, 44_200);
    assert_eq!(sess.output_tokens, 1_500);
}

#[test]
fn parses_claude_stream_deduplicating_partial_messages_and_reading_context_window() {
    let stream = [
        r#"{"type":"assistant","message":{"id":"msg_1","model":"claude-sonnet-4-5","usage":{"input_tokens":400,"cache_read_input_tokens":12000,"cache_creation_input_tokens":600,"output_tokens":50}}}"#,
        r#"{"type":"assistant","message":{"id":"msg_1","model":"claude-sonnet-4-5","usage":{"input_tokens":400,"cache_read_input_tokens":12000,"cache_creation_input_tokens":600,"output_tokens":180}}}"#,
        r#"{"type":"assistant","message":{"id":"msg_2","model":"claude-sonnet-4-5","usage":{"input_tokens":300,"cache_read_input_tokens":13200,"cache_creation_input_tokens":0,"output_tokens":420}}}"#,
        r#"{"type":"result","subtype":"success","num_turns":2,"total_cost_usd":0.042,"usage":{"input_tokens":700,"cache_read_input_tokens":25200,"cache_creation_input_tokens":600,"output_tokens":600},"modelUsage":{"claude-sonnet-4-5":{"inputTokens":700,"outputTokens":600,"cacheReadInputTokens":25200,"contextWindow":200000}}}"#,
    ]
    .join("\n");

    let u = parse_claude_stream_usage(&stream).expect("claude usage");
    assert_eq!(u.calls, 2);
    assert_eq!(u.model, "claude-sonnet-4-5");
    assert_eq!(u.input_tokens, 700);
    assert_eq!(u.cache_read_tokens, 25_200);
    assert_eq!(u.cache_write_tokens, 600);
    assert_eq!(u.output_tokens, 600);
    assert_eq!(u.latest_input_tokens, 300);
    assert_eq!(u.latest_cache_read_tokens, 13_200);
    assert_eq!(u.latest_output_tokens, 420);
    assert_eq!(u.context_window, Some(200_000));
    assert!((u.cost_usd.unwrap() - 0.042).abs() < 1e-6);
}

#[test]
fn parses_codex_rollout_normalizing_cached_input_tokens() {
    let path = std::env::temp_dir().join(format!("one_codex_usage_{}.jsonl", uid("tst")));
    let mut f = File::create(&path).unwrap();
    writeln!(
        f,
        r#"{{"type":"token_usage_record","payload":{{"turn_id":"t1","model":"gpt-5.4","usage":{{"input_tokens":118981,"cached_input_tokens":118870,"cache_write_input_tokens":0,"output_tokens":4186,"reasoning_output_tokens":7}},"turn_token_usage":{{"input_tokens":200000,"cached_input_tokens":180000,"cache_write_input_tokens":0,"output_tokens":5000,"reasoning_output_tokens":120}},"thread_token_usage":{{"input_tokens":500000,"cached_input_tokens":450000,"cache_write_input_tokens":0,"output_tokens":12000,"reasoning_output_tokens":400}}}}}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"model_context_window":400000}}}}}}"#
    )
    .unwrap();

    let u = parse_codex_rollout_file(&path).expect("codex usage");
    let _ = std::fs::remove_file(&path);

    // Uncached input = input_tokens - cached_input_tokens
    assert_eq!(u.latest_input_tokens, 111);
    assert_eq!(u.latest_cache_read_tokens, 118_870);
    assert_eq!(u.latest_context_tokens(), 118_981);
    assert_eq!(u.latest_output_tokens, 4_186);
    assert_eq!(u.latest_reasoning_tokens, 7);
    assert_eq!(u.input_tokens, 20_000);
    assert_eq!(u.cache_read_tokens, 180_000);
    assert_eq!(u.context_window, Some(400_000));

    let sess = u.session.expect("codex session");
    assert_eq!(sess.input_tokens, 50_000);
    assert_eq!(sess.cache_read_tokens, 450_000);
    assert_eq!(sess.output_tokens, 12_000);
    assert_eq!(sess.reasoning_tokens, 400);
}

#[test]
fn parses_qoder_session_credits_and_context_ratio() {
    let path = std::env::temp_dir().join(format!("one_qoder_usage_{}.jsonl", uid("tst")));
    let mut f = File::create(&path).unwrap();
    writeln!(f, r#"{{"type":"user","message":{{"role":"user","content":"hello"}}}}"#).unwrap();
    writeln!(
        f,
        r#"{{"type":"assistant","message":{{"id":"m1","model":"efficient","usage":{{"input_tokens":0,"output_tokens":0,"request_id":"req_1","credits":0.15,"context_usage_ratio":0.18}}}}}}"#
    )
    .unwrap();
    writeln!(
        f,
        r#"{{"type":"assistant","message":{{"id":"m2","model":"efficient","usage":{{"input_tokens":0,"output_tokens":0,"request_id":"req_2","credits":0.25,"context_usage_ratio":0.378}}}}}}"#
    )
    .unwrap();

    let u = parse_qoder_session_file(&path).expect("qoder usage");
    let _ = std::fs::remove_file(&path);

    assert_eq!(u.calls, 2);
    assert_eq!(u.model, "efficient");
    assert!((u.credits.unwrap() - 0.40).abs() < 1e-6);
    assert!((u.context_usage_ratio.unwrap() - 0.378).abs() < 1e-6);
    let sess = u.session.expect("qoder session");
    assert_eq!(sess.turns, 1);
    assert_eq!(sess.calls, 2);
    assert!((sess.credits - 0.40).abs() < 1e-6);
}
