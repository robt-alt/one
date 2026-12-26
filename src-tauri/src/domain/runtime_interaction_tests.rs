use super::*;

#[test]
fn permission_mode_and_context_scope_helpers_behave_consistently() {
    assert_eq!(
        RuntimePermissionMode::from_str_lossy("readonly"),
        RuntimePermissionMode::ReadOnly
    );
    assert_eq!(
        RuntimePermissionMode::from_str_lossy("supervised"),
        RuntimePermissionMode::Supervised
    );
    assert_eq!(
        RuntimePermissionMode::from_str_lossy("auto"),
        RuntimePermissionMode::FullAuto
    );
    assert_eq!(
        RuntimePermissionMode::from_str_lossy("safe"),
        RuntimePermissionMode::SandboxAskEscalation
    );

    let empty = RuntimeInteractionContext::default();
    assert!(!is_approved_work_order_ctx(None));
    assert!(!is_approved_work_order_ctx(Some(&empty)));
    assert!(!has_host_session_grant_scope(None));
    assert!(!has_host_session_grant_scope(Some(&empty)));

    let room_only = RuntimeInteractionContext {
        room_id: "rm_1".to_string(),
        ..Default::default()
    };
    assert!(!is_approved_work_order_ctx(Some(&room_only)));
    assert!(has_host_session_grant_scope(Some(&room_only)));

    let work_order = RuntimeInteractionContext {
        room_id: "rm_1".to_string(),
        order_id: "wo_1".to_string(),
        unit_id: "wu_1".to_string(),
        ..Default::default()
    };
    assert!(is_approved_work_order_ctx(Some(&work_order)));
    assert!(has_host_session_grant_scope(Some(&work_order)));
}
