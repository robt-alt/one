use super::*;

fn mk_job(room: &str, agent: &str, provider: &str) -> ScheduledJournalJob {
    ScheduledJournalJob {
        room_id: room.to_string(),
        agent_id: agent.to_string(),
        provider: provider.to_string(),
        kind: JournalJobKind::StageReport,
    }
}

#[test]
fn queue_enforces_per_provider_serial_stagger_cooldown_and_foreground_requeue_to_tail() {
    let mut q = SchedulerQueueState::default();
    assert!(q.enqueue(mk_job("r1", "a1", "codex")));
    assert!(q.enqueue(mk_job("r1", "a2", "codex")));
    assert!(q.enqueue(mk_job("r1", "a3", "codex")));
    // Duplicate enqueue for already-queued member is ignored
    assert!(!q.enqueue(mk_job("r1", "a2", "codex")));
    assert!(q.enqueue(mk_job("r1", "b1", "claude_code")));

    // 1. Pick first codex job (`a1`) and first claude_code job (`b1`), hitting global cap 2
    let j1 = q.pick_next_runnable(100.0, |_| false).unwrap();
    assert_eq!(j1.agent_id, "a1");
    let j2 = q.pick_next_runnable(100.0, |_| false).unwrap();
    assert_eq!(j2.agent_id, "b1");
    // Global concurrency = 2 blocks further picks
    assert!(q.pick_next_runnable(100.0, |_| false).is_none());

    // 2. Finish `a1` using CLI -> triggers 9s stagger cooldown on `codex`
    q.mark_completed("codex", 105.0, true);
    // Still inside 9s cooldown at t=110.0 -> `a2` must NOT launch yet
    assert!(q.pick_next_runnable(110.0, |_| false).is_none());

    // 3. Cooldown expired at t=115.0, BUT foreground work arrived on `codex`!
    //    `a2` must yield AND rotate to the tail behind `a3`!
    assert!(q.pick_next_runnable(115.0, |p| p == "codex").is_none());
    let order: Vec<String> = q
        .pending_for_provider("codex")
        .into_iter()
        .map(|j| j.agent_id)
        .collect();
    assert_eq!(order, vec!["a3".to_string(), "a2".to_string()]);

    // 4. Once foreground becomes idle, `a3` runs first, then `a2` after zero-CLI completion (0 cooldown)!
    let j3 = q.pick_next_runnable(116.0, |_| false).unwrap();
    assert_eq!(j3.agent_id, "a3");
    // Per-provider concurrency=1 prevents `a2` while `a3` is in flight
    assert!(q.pick_next_runnable(116.0, |_| false).is_none());

    // Completing `a3` with `used_cli = false` (e.g. zero-LLM range extension) skips cooldown!
    q.mark_completed("codex", 116.5, false);
    let j4 = q.pick_next_runnable(116.5, |_| false).unwrap();
    assert_eq!(j4.agent_id, "a2");
}

#[test]
fn spawn_memory_task_runs_even_outside_tokio_runtime() {
    // Mirrors Tauri's `.setup(|app| ...)` main OS thread where `Handle::try_current()` is `Err`.
    assert!(tokio::runtime::Handle::try_current().is_err());
    let (tx, rx) = std::sync::mpsc::channel();
    spawn_memory_task(async move {
        let _ = tx.send(42);
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3))
            .expect("spawn_memory_task must fall back to tauri::async_runtime::spawn"),
        42
    );
}
