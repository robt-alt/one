use super::*;
use std::time::Duration;

#[test]
fn foreground_guard_tracks_provider_load_and_wakes_background_cancel_immediately() {
    let hub = ProviderActivityHub::new();
    assert!(!hub.is_provider_busy("codex"));

    let bg = hub.register_background_job("r1", "dev_1");
    let tok = bg.cancel_token();
    assert!(!tok.is_cancelled());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let hub_clone = hub.clone();
        let tok_wait = tok.clone();
        let waiter = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(2), tok_wait.cancelled())
                .await
                .is_ok()
        });
        tokio::task::yield_now().await;

        {
            let _fg = hub_clone.acquire_foreground("codex", "r1", "dev_1");
            assert!(hub_clone.is_provider_busy("codex"));
            assert!(!hub_clone.is_provider_busy("claude_code"));
            assert!(tok.is_cancelled(), "foreground targeting same member must cancel bg job");
            assert!(waiter.await.unwrap(), "Notify waiter must wake immediately on cancel");
        }
        assert!(!hub_clone.is_provider_busy("codex"));
    });
}
