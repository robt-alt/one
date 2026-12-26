use super::*;
use crate::shared::events::DomainEvent;
use crate::shared::paths::AppPaths;

struct NoopBus;
impl EventBus for NoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

#[tokio::test]
async fn sequential_wave_tracks_pending_ids_and_preserves_lead_need_human_until_complete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = AppPaths::from_data_dir(tmp.path().to_path_buf());
    let db = Database::open(&paths.db_path).expect("open db");
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let work = WorkService::new(paths, db.clone(), events.clone(), sidecar.clone());
    let state = OrchestratorState::new(db, events, sidecar, work, None);

    let trace_id = 462;
    let hop = 1;
    state.register_wave_targets(trace_id, hop, &["ag_7".into(), "ag_2".into()]);

    // Lead (`ag_7`) finishes first with `NEED_HUMAN`; `ag_2` is still pending so wave is NOT complete.
    let c1 = state
        .finish_wave_member(
            trace_id,
            hop,
            "ag_7",
            "设计小芳",
            "待用户确认方向",
            None,
            false,
            true,
        )
        .await;
    assert!(!c1.complete);
    assert_eq!(c1.pending_ids, vec!["ag_2".to_string()]);

    // Commentator (`ag_2`) finishes second without repeating `NEED_HUMAN`; completed wave still
    // propagates `any_need_human = true` so relay stops cleanly awaiting the user.
    let c2 = state
        .finish_wave_member(trace_id, hop, "ag_2", "方案专家", "", None, false, false)
        .await;
    assert!(c2.complete);
    assert!(c2.pending_ids.is_empty());
    assert!(c2.any_need_human);
    assert_eq!(
        c2.speakers,
        vec!["设计小芳".to_string(), "方案专家".to_string()]
    );
}
