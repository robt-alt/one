use super::*;

#[test]
fn parses_blocked_upstream_from_tag_and_json_and_prioritizes_over_approval() {
    let valid = vec!["wu_1".to_string()];
    let from_tag = parse_review_verdict(
        "Upstream local service port is not listening; unit code itself is clean.\n[VERDICT: BLOCKED_UPSTREAM | ROLE: execution]",
        &valid,
    );
    assert_eq!(from_tag.verdict.as_deref(), Some("blocked_upstream"));
    assert_eq!(from_tag.blocker_role, "execution");
    assert!(from_tag.target_unit_ids.is_empty());

    let from_json = parse_review_verdict(
        r#"```json
{"verdict":"blocked_upstream","blocker_role":"execution","summary":"Dependency service unreachable"}
```"#,
        &valid,
    );
    assert_eq!(from_json.verdict.as_deref(), Some("blocked_upstream"));
    assert_eq!(from_json.blocker_role, "execution");
    assert_eq!(from_json.summary, "Dependency service unreachable");

    let agg = aggregate_review_verdicts(&[
        ("Reviewer A".to_string(), from_json),
        (
            "Reviewer B".to_string(),
            ParsedReviewVerdict {
                verdict: Some("approved".to_string()),
                target_unit_ids: vec![],
                raw_target_ids: vec![],
                blocker_role: String::new(),
                summary: "Static code looks fine".to_string(),
            },
        ),
    ]);
    assert_eq!(agg.verdict.as_deref(), Some("blocked_upstream"));
    assert_eq!(agg.blocker_role, "execution");
    assert!(agg.summary.contains("[Reviewer A]"));
    assert!(agg.summary.contains("[Reviewer B]"));
}
