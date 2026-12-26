use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::AbortHandle;

use crate::application::memory::{ExperienceDistiller, MilestoneService, ProviderActivityHub};
use crate::application::runtime_interaction_hub::RuntimeInteractionHub;
use crate::application::work::WorkService;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::routing_rules::RerouteHint;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::{McpTurnLease, McpTurnScope, OnePlatformMcpServer};
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::shared::events::EventBus;
use crate::shared::paths::default_workspace_dir;

/// Tracks completion state for one wave `(trace_id, hop)` (parallel or sequential).
#[derive(Default)]
pub(crate) struct WaveState {
    pub pending: HashSet<String>,
    pub speakers: Vec<String>,
    pub hints: Vec<(String, String)>,
    pub reroutes: Vec<RerouteHint>,
    pub done_flags: Vec<bool>,
    pub any_need_human: bool,
}

/// Wave progress summary returned after each member finishes.
#[derive(Default)]
pub(crate) struct WaveCompletion {
    pub complete: bool,
    pub speakers: Vec<String>,
    pub hints: Vec<(String, String)>,
    pub reroutes: Vec<RerouteHint>,
    pub all_done: bool,
    pub any_need_human: bool,
    /// Remaining wave member IDs still queued/running when `complete == false`.
    pub pending_ids: Vec<String>,
}

/// Shared concurrency primitives, wave tracking, and cancellation registry for `OrchestratorService`.
pub(crate) struct OrchestratorState {
    pub db: Database,
    pub events: Arc<dyn EventBus>,
    pub sidecar: BuiltinSidecarManager,
    pub work: WorkService,
    pub platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    pub interactions: OnceLock<Arc<RuntimeInteractionHub>>,
    pub provider_activity: OnceLock<ProviderActivityHub>,
    pub experience_distiller: OnceLock<ExperienceDistiller>,
    pub milestones: OnceLock<MilestoneService>,
    pub runtime_pool: OnceLock<Arc<PersistentRuntimePool>>,
    session_locks: StdMutex<HashMap<(String, String), Arc<AsyncMutex<()>>>>,
    wave_locks: StdMutex<HashMap<i64, Arc<AsyncMutex<()>>>>,
    waves: StdMutex<HashMap<(i64, i32), WaveState>>,
    trace_required: StdMutex<HashMap<i64, HashSet<String>>>,
    goal_shift_paused_traces: StdMutex<HashSet<i64>>,
    active_handles: StdMutex<HashMap<String, Vec<AbortHandle>>>,
    concluding_huddles: Arc<StdMutex<HashSet<String>>>,
}

pub(crate) struct HuddleConclusionGuard {
    room_id: String,
    set: Arc<StdMutex<HashSet<String>>>,
}

impl Drop for HuddleConclusionGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.room_id);
        }
    }
}

impl OrchestratorState {
    pub fn new(
        db: Database,
        events: Arc<dyn EventBus>,
        sidecar: BuiltinSidecarManager,
        work: WorkService,
        platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    ) -> Self {
        Self {
            db,
            events,
            sidecar,
            work,
            platform_mcp,
            interactions: OnceLock::new(),
            provider_activity: OnceLock::new(),
            experience_distiller: OnceLock::new(),
            milestones: OnceLock::new(),
            runtime_pool: OnceLock::new(),
            session_locks: StdMutex::new(HashMap::new()),
            wave_locks: StdMutex::new(HashMap::new()),
            waves: StdMutex::new(HashMap::new()),
            trace_required: StdMutex::new(HashMap::new()),
            goal_shift_paused_traces: StdMutex::new(HashSet::new()),
            active_handles: StdMutex::new(HashMap::new()),
            concluding_huddles: Arc::new(StdMutex::new(HashSet::new())),
        }
    }

    pub fn try_begin_huddle_conclusion(&self, huddle_room_id: &str) -> Option<HuddleConclusionGuard> {
        let mut set = self.concluding_huddles.lock().unwrap();
        if set.insert(huddle_room_id.to_string()) {
            Some(HuddleConclusionGuard {
                room_id: huddle_room_id.to_string(),
                set: self.concluding_huddles.clone(),
            })
        } else {
            None
        }
    }

    pub fn register_platform_mcp_turn(&self, scope: McpTurnScope) -> Option<McpTurnLease> {
        self.platform_mcp
            .as_ref()
            .map(|srv| srv.register_turn(scope))
    }

    pub fn build_local_provider_ctx(&self) -> (LocalProviderContext, PromptLocale) {
        let settings_repo = SettingsRepo::new(self.db.clone());
        let fallback_ws = default_workspace_dir();
        let settings = settings_repo
            .get(&fallback_ws)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));
        let locale = PromptLocale::from_code(&settings.locale);
        (
            LocalProviderContext {
                sidecar: self.sidecar.clone(),
                runtime_dir: Some(self.sidecar.runtime_dir().to_path_buf()),
                ollama_base_url: settings.ollama_base_url,
                builtin_default_model: settings.builtin_model_id,
                acp_agents: settings.acp_agents,
                provider_configs: settings.provider_configs,
                json_schema: None,
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: self.runtime_pool.get().cloned(),
                persistent_slot_key: None,
            },
            locale,
        )
    }

    pub fn session_lock(&self, room_id: &str, agent_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.session_locks.lock().unwrap();
        map.entry((room_id.to_string(), agent_id.to_string()))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    pub fn wave_lock(&self, trace_id: i64) -> Arc<AsyncMutex<()>> {
        let mut map = self.wave_locks.lock().unwrap();
        map.entry(trace_id)
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    pub fn track_handle(&self, room_id: &str, handle: AbortHandle) {
        let mut map = self.active_handles.lock().unwrap();
        let vec = map.entry(room_id.to_string()).or_default();
        vec.retain(|h| !h.is_finished());
        vec.push(handle);
    }

    pub fn abort_room_handles(&self, room_id: &str) -> usize {
        let mut cancelled = 0usize;
        let mut map = self.active_handles.lock().unwrap();
        if let Some(handles) = map.remove(room_id) {
            for h in handles {
                if !h.is_finished() {
                    h.abort();
                    cancelled += 1;
                }
            }
        }
        cancelled
    }

    pub fn register_wave_targets(&self, trace_id: i64, hop: i32, target_ids: &[String]) {
        let mut waves = self.waves.lock().unwrap();
        let entry = waves.entry((trace_id, hop)).or_default();
        for id in target_ids {
            entry.pending.insert(id.clone());
        }
    }

    pub fn set_required_members(&self, trace_id: i64, member_ids: &[String]) {
        let mut map = self.trace_required.lock().unwrap();
        map.insert(trace_id, member_ids.iter().cloned().collect());
    }

    pub fn pending_required_ids(&self, trace_id: i64) -> Vec<String> {
        let map = self.trace_required.lock().unwrap();
        map.get(&trace_id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn has_pending_required(&self, trace_id: i64) -> bool {
        self.trace_required.lock().unwrap().contains_key(&trace_id)
    }

    /// Pause `trace_id` while awaiting user confirmation on a `[GOAL_SHIFT]` prompt.
    /// Returns `true` if newly paused (caller owns creating the confirmation card), `false` if
    /// another parallel member already paused this trace. Also clears pending wave/required entries
    /// so no auto-relay fires before the user decides.
    pub fn pause_trace_for_goal_shift(&self, trace_id: i64) -> bool {
        let inserted = {
            let mut paused = self.goal_shift_paused_traces.lock().unwrap();
            paused.insert(trace_id)
        };
        if inserted {
            self.trace_required.lock().unwrap().remove(&trace_id);
            self.waves
                .lock()
                .unwrap()
                .retain(|(tid, _), _| *tid != trace_id);
        }
        inserted
    }

    pub fn is_trace_paused_for_goal_shift(&self, trace_id: Option<i64>) -> bool {
        let Some(tid) = trace_id else {
            return false;
        };
        self.goal_shift_paused_traces.lock().unwrap().contains(&tid)
    }

    pub fn clear_trace_goal_shift_pause(&self, trace_id: i64) {
        self.goal_shift_paused_traces
            .lock()
            .unwrap()
            .remove(&trace_id);
    }

    pub fn discard_wave_member(&self, trace_id: Option<i64>, hop: i32, agent_id: &str) {
        let Some(tid) = trace_id else {
            return;
        };
        {
            let mut req_map = self.trace_required.lock().unwrap();
            if let Some(set) = req_map.get_mut(&tid) {
                set.remove(agent_id);
                if set.is_empty() {
                    req_map.remove(&tid);
                }
            }
        }
        {
            let mut waves = self.waves.lock().unwrap();
            if let Some(ws) = waves.get_mut(&(tid, hop)) {
                ws.pending.remove(agent_id);
                if ws.pending.is_empty() {
                    waves.remove(&(tid, hop));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn finish_wave_member(
        &self,
        trace_id: i64,
        hop: i32,
        agent_id: &str,
        display_name: &str,
        next_hint: &str,
        reroute: Option<RerouteHint>,
        reply_done: bool,
        need_human: bool,
    ) -> WaveCompletion {
        let wlock = self.wave_lock(trace_id);
        let _wguard = wlock.lock().await;
        {
            let mut req = self.trace_required.lock().unwrap();
            if let Some(set) = req.get_mut(&trace_id) {
                set.remove(agent_id);
                if set.is_empty() {
                    req.remove(&trace_id);
                }
            }
        }
        let mut waves = self.waves.lock().unwrap();
        let entry = waves.entry((trace_id, hop)).or_default();
        entry.pending.remove(agent_id);
        if !entry.speakers.iter().any(|s| s == display_name) {
            entry.speakers.push(display_name.to_string());
        }
        if !next_hint.is_empty() {
            entry.hints.push((display_name.to_string(), next_hint.to_string()));
        }
        if let Some(rr) = reroute {
            entry.reroutes.push(rr);
        }
        entry.done_flags.push(reply_done);
        entry.any_need_human |= need_human;
        let pending_ids: Vec<String> = entry.pending.iter().cloned().collect();
        if pending_ids.is_empty() {
            if let Some(finished) = waves.remove(&(trace_id, hop)) {
                let all_done =
                    !finished.done_flags.is_empty() && finished.done_flags.iter().all(|&f| f);
                return WaveCompletion {
                    complete: true,
                    speakers: finished.speakers,
                    hints: finished.hints,
                    reroutes: finished.reroutes,
                    all_done,
                    any_need_human: finished.any_need_human,
                    pending_ids: Vec::new(),
                };
            }
        }
        WaveCompletion {
            pending_ids,
            ..Default::default()
        }
    }
}

/// Spawn an orchestration task safely whether called inside a Tokio worker or from a sync thread.
pub(crate) fn spawn_background<F>(fut: F) -> AbortHandle
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    crate::shared::runtime::spawn_abortable(fut)
}

#[cfg(test)]
#[path = "runtime_state_tests.rs"]
mod tests;
