use super::*;

#[test]
fn agy_readonly_prefers_default_over_plan_while_other_acp_providers_keep_plan() {
    let agy_ro = acp_mode_candidates("agy", "readonly");
    assert!(
        !agy_ro.contains(&"plan"),
        "agy readonly must not select plan mode (avoids /plan template injection): {agy_ro:?}"
    );
    assert!(agy_ro.contains(&"default"));

    let qoder_ro = acp_mode_candidates("qodercli", "readonly");
    assert_eq!(qoder_ro[0], "plan");
}
