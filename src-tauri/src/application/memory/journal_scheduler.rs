//! Per-agent 30-minute independent idle scheduler for Personal Stage Reports (`阶段报告`).
//!
//! Enforces all 5 protection guards against CLI/provider overload:
//! 1. **Per-Provider Concurrency = 1** (serial queue per CLI backend such as `codex`/`claude_code`).
//! 2. **Global Background Cap (<= 2) + Stagger Cooldown (9s)** after each CLI run on a provider.
//! 3. **Foreground Yield & Requeue-to-Tail**: if foreground chat/Workbench is busy on provider `P`,
//!    a queued background job does NOT start — it rotates to the back of `P`'s queue until idle.
//!    If foreground arrives targeting the exact in-flight `(room_id, agent_id)`, it cancels immediately.
//! 4. **Min-Activity Guard** (in `JournalService`): skips trivial acknowledgements with 0 CLI calls.
//! 5. **Zero-LLM Similarity Pre-Check** (in `JournalService`): extends previous Stage Report range
//!    with 0 CLI calls and 0 cooldown when follow-up continues the same topic.
//!
//! Also runs a delayed **Restart Catch-Up** scan for >=30m quiet unsettled windows left before app close.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use crate::application::memory::journal_service::JournalService;
use crate::application::memory::spawn_memory_task;
use crate::domain::journal::local_iso_week_key;
use crate::infra::sqlite::{journal_repo::JournalRepo, room_repo::RoomRepo};
use crate::shared::time::now_epoch;

/// Per-agent quiet duration required before auto-generating a Stage Report (30 minutes).
pub const AGENT_IDLE_SECS: f64 = 30.0 * 60.0;
/// Stagger cooldown between consecutive CLI Stage Report runs on the same provider.
pub const PROVIDER_STAGGER_COOLDOWN_SECS: f64 = 9.0;
/// Maximum concurrent background Stage Report jobs across distinct providers.
pub const MAX_GLOBAL_BG_CONCURRENCY: usize = 2;
/// Delayed startup catch-up wait after app launch (avoids competing with startup warmups).
const STARTUP_CATCHUP_DELAY_SECS: u64 = 20;
/// Low-frequency DB scan interval for newly quiet agents.
const SCAN_INTERVAL_SECS: u64 = 60;
/// Queue drain tick interval.
const DRAIN_TICK_SECS: u64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JournalJobKind {
    StageReport,
    WeeklyRollup { week_key: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledJournalJob {
    pub room_id: String,
    pub agent_id: String,
    pub provider: String,
    pub kind: JournalJobKind,
}

impl ScheduledJournalJob {
    pub fn job_key(&self) -> (String, String, String) {
        let tag = match &self.kind {
            JournalJobKind::StageReport => "stage".to_string(),
            JournalJobKind::WeeklyRollup { week_key } => format!("weekly:{week_key}"),
        };
        (self.room_id.clone(), self.agent_id.clone(), tag)
    }
}

/// Pure, deterministic in-memory queue state machine implementing Guards #1, #2, and #3.
/// Separated from Tokio timers so every concurrency, cooldown, and requeue-to-tail invariant
/// is 100% deterministically unit-tested without real sleeps.
#[derive(Debug, Default)]
pub struct SchedulerQueueState {
    queues_by_provider: HashMap<String, VecDeque<ScheduledJournalJob>>,
    queued_jobs: HashSet<(String, String, String)>,
    in_flight_by_provider: HashMap<String, ScheduledJournalJob>,
    cooldown_until_by_provider: HashMap<String, f64>,
    provider_order: Vec<String>,
}

impl SchedulerQueueState {
    pub fn enqueue(&mut self, job: ScheduledJournalJob) -> bool {
        let jkey = job.job_key();
        if self.queued_jobs.contains(&jkey) {
            return false;
        }
        if self
            .in_flight_by_provider
            .values()
            .any(|j| j.job_key() == jkey)
        {
            return false;
        }
        let pkey = normalize_provider_key(&job.provider);
        if !self.provider_order.contains(&pkey) {
            self.provider_order.push(pkey.clone());
        }
        self.queued_jobs.insert(jkey);
        self.queues_by_provider
            .entry(pkey)
            .or_default()
            .push_back(job);
        true
    }

    /// Pick at most one next runnable job respecting:
    /// - Global concurrency <= `MAX_GLOBAL_BG_CONCURRENCY`
    /// - Per-provider concurrency = 1
    /// - Per-provider stagger cooldown (`PROVIDER_STAGGER_COOLDOWN_SECS`)
    /// - Foreground Yield & Requeue-to-Tail: if `is_provider_busy_fg(provider)` is `true`,
    ///   the front job yields without starting and rotates to the back of that provider's queue.
    pub fn pick_next_runnable<F>(
        &mut self,
        now_secs: f64,
        is_provider_busy_fg: F,
    ) -> Option<ScheduledJournalJob>
    where
        F: Fn(&str) -> bool,
    {
        if self.in_flight_by_provider.len() >= MAX_GLOBAL_BG_CONCURRENCY {
            return None;
        }

        for idx in 0..self.provider_order.len() {
            let pkey = self.provider_order[idx].clone();
            if self.in_flight_by_provider.contains_key(&pkey) {
                continue;
            }
            if let Some(&until) = self.cooldown_until_by_provider.get(&pkey) {
                if now_secs < until {
                    continue;
                }
            }
            let Some(queue) = self.queues_by_provider.get_mut(&pkey) else {
                continue;
            };
            if queue.is_empty() {
                continue;
            }
            // Guard #3: Foreground busy -> yield immediately and requeue front item to tail!
            if is_provider_busy_fg(&pkey) {
                if let Some(yielded) = queue.pop_front() {
                    queue.push_back(yielded);
                }
                continue;
            }
            if let Some(job) = queue.pop_front() {
                self.queued_jobs.remove(&job.job_key());
                self.in_flight_by_provider.insert(pkey, job.clone());
                return Some(job);
            }
        }
        None
    }

    pub fn mark_completed(&mut self, provider: &str, now_secs: f64, used_cli: bool) {
        let pkey = normalize_provider_key(provider);
        self.in_flight_by_provider.remove(&pkey);
        if used_cli {
            self.cooldown_until_by_provider
                .insert(pkey, now_secs + PROVIDER_STAGGER_COOLDOWN_SECS);
        }
    }

    pub fn pending_for_provider(&self, provider: &str) -> Vec<ScheduledJournalJob> {
        let pkey = normalize_provider_key(provider);
        self.queues_by_provider
            .get(&pkey)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }
}

fn normalize_provider_key(raw: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() {
        "default".to_string()
    } else {
        clean
    }
}

#[derive(Clone)]
pub struct JournalScheduler {
    service: JournalService,
    state: Arc<Mutex<SchedulerQueueState>>,
    started: Arc<AtomicBool>,
}

impl JournalScheduler {
    pub fn new(service: JournalService) -> Self {
        Self {
            service,
            state: Arc::new(Mutex::new(SchedulerQueueState::default())),
            started: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Start the low-overhead background scan & throttled drain loop (idempotent).
    pub fn start(&self) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }

        let sched = self.clone();
        tracing::info!(
            "[journal:scheduler] started (idle={}s, startup_catchup={}s, scan={}s)",
            AGENT_IDLE_SECS as u64,
            STARTUP_CATCHUP_DELAY_SECS,
            SCAN_INTERVAL_SECS
        );
        spawn_memory_task(async move {
            // Delayed startup catch-up scan for any unsettled >=30m quiet windows from prior run
            tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY_SECS)).await;
            sched.scan_and_enqueue_idle();

            let mut scan_tick = tokio::time::interval(Duration::from_secs(SCAN_INTERVAL_SECS));
            let mut drain_tick = tokio::time::interval(Duration::from_secs(DRAIN_TICK_SECS));
            loop {
                tokio::select! {
                    _ = scan_tick.tick() => {
                        sched.scan_and_enqueue_idle();
                    }
                    _ = drain_tick.tick() => {
                        sched.drain_ready_jobs();
                    }
                }
            }
        });
    }

    pub fn scan_and_enqueue_idle(&self) -> usize {
        let cutoff = now_epoch() - AGENT_IDLE_SECS;
        let room_repo = RoomRepo::new(self.service.db().clone());
        let candidates = match room_repo.list_idle_journal_candidates(cutoff) {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(
                    "[journal:scheduler] failed to scan idle candidates: {}",
                    err.detail
                );
                return 0;
            }
        };
        let mut added = 0usize;
        let mut added_weekly = 0usize;
        let current_week = local_iso_week_key(now_epoch());
        let journal_repo = JournalRepo::new(self.service.db().clone());
        let weekly_candidates = match journal_repo.list_pending_past_week_rollups(&current_week) {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(
                    "[journal:scheduler] failed to scan pending past-week rollups: {}",
                    err.detail
                );
                Vec::new()
            }
        };

        if let Ok(mut q) = self.state.lock() {
            for cand in candidates {
                if q.enqueue(ScheduledJournalJob {
                    room_id: cand.room_id,
                    agent_id: cand.agent_id,
                    provider: cand.provider,
                    kind: JournalJobKind::StageReport,
                }) {
                    added += 1;
                }
            }
            for wc in weekly_candidates {
                if q.enqueue(ScheduledJournalJob {
                    room_id: wc.room_id,
                    agent_id: wc.agent_id,
                    provider: wc.provider,
                    kind: JournalJobKind::WeeklyRollup {
                        week_key: wc.week_key,
                    },
                }) {
                    added_weekly += 1;
                }
            }
        }
        if added > 0 || added_weekly > 0 {
            tracing::info!(
                "[journal:scheduler] enqueued {} stage report(s) + {} cross-week rollup(s)",
                added,
                added_weekly
            );
        }
        added + added_weekly
    }

    fn drain_ready_jobs(&self) {
        let activity = self.service.activity().clone();
        loop {
            let next_job = {
                let Ok(mut q) = self.state.lock() else {
                    break;
                };
                q.pick_next_runnable(now_epoch(), |p| activity.is_provider_busy(p))
            };
            let Some(job) = next_job else {
                break;
            };

            // Register the cancellation handle synchronously BEFORE spawning so foreground traffic
            // arriving immediately after `pick_next_runnable` can never miss the background job.
            let bg_guard = activity.register_background_job(&job.room_id, &job.agent_id);
            if activity.is_provider_busy(&job.provider) {
                drop(bg_guard);
                if let Ok(mut q) = self.state.lock() {
                    q.mark_completed(&job.provider, now_epoch(), false);
                    let _ = q.enqueue(job);
                }
                break;
            }

            let svc = self.service.clone();
            let state = self.state.clone();
            spawn_memory_task(async move {
                let _bg_guard = bg_guard;
                let cancel_token = _bg_guard.cancel_token();
                let used_cli = match &job.kind {
                    JournalJobKind::StageReport => {
                        match svc
                            .generate_stage_report(
                                &job.room_id,
                                &job.agent_id,
                                false,
                                Some(cancel_token),
                            )
                            .await
                        {
                            Ok(o) => o.used_cli(),
                            Err(err) => {
                                tracing::warn!(
                                    "[journal:scheduler] background stage report error for {}/{}: {}",
                                    job.room_id,
                                    job.agent_id,
                                    err.detail
                                );
                                false
                            }
                        }
                    }
                    JournalJobKind::WeeklyRollup { week_key } => {
                        match svc
                            .distill_weekly_rollup_for_member(
                                &job.room_id,
                                &job.agent_id,
                                week_key,
                                false,
                                Some(cancel_token),
                            )
                            .await
                        {
                            Ok(Some((_, cli))) => cli,
                            Ok(None) => false,
                            Err(err) => {
                                tracing::warn!(
                                    "[journal:scheduler] background weekly rollup error for {}/{} ({}): {}",
                                    job.room_id,
                                    job.agent_id,
                                    week_key,
                                    err.detail
                                );
                                false
                            }
                        }
                    }
                };
                if let Ok(mut q) = state.lock() {
                    q.mark_completed(&job.provider, now_epoch(), used_cli);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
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
}
