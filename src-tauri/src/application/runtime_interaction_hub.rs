use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::oneshot;

use crate::domain::runtime_interaction::{
    ApprovalCategory, ApprovalDecision, RuntimeInteractionFuture, RuntimeInteractionHandler,
    RuntimeInteractionKind, RuntimeInteractionRequest, RuntimeInteractionResponse,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};

struct PendingEntry {
    request: RuntimeInteractionRequest,
    tx: Option<oneshot::Sender<RuntimeInteractionResponse>>,
}

/// Scope for a user's `AllowSession` ("本轮会话允许") approval grant.
/// Held strictly in host memory so underlying CLIs whose native session rules only match
/// a single command prefix (e.g. `qodercli --acp`, Codex `acceptForSession`, Claude prefix
/// suggestions) never re-prompt on every subsequent command of the same category within
/// the same WorkUnit or chat session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SessionGrantScope {
    WorkUnit {
        order_id: String,
        unit_id: String,
        agent_id: String,
    },
    RoomAgent {
        room_id: String,
        agent_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionGrantKey {
    scope: SessionGrantScope,
    category: ApprovalCategory,
}

impl SessionGrantKey {
    fn from_request(req: &RuntimeInteractionRequest) -> Option<Self> {
        if req.kind != RuntimeInteractionKind::Approval || !req.allow_session_option {
            return None;
        }
        let scope = if !req.order_id.trim().is_empty() {
            SessionGrantScope::WorkUnit {
                order_id: req.order_id.clone(),
                unit_id: req.unit_id.clone(),
                agent_id: req.agent_id.clone(),
            }
        } else if !req.room_id.trim().is_empty() {
            SessionGrantScope::RoomAgent {
                room_id: req.room_id.clone(),
                agent_id: req.agent_id.clone(),
            }
        } else {
            return None;
        };
        Some(Self {
            scope,
            category: req.category,
        })
    }
}

/// Single mutex-protected state so grant checks + pending insertion and grant insertion +
/// sibling auto-resolution are strictly atomic with zero TOCTOU window.
struct HubState {
    pending: HashMap<String, PendingEntry>,
    session_grants: HashSet<SessionGrantKey>,
}

/// RAII cleanup guard ensuring that if an awaited turn is aborted (Stop Room, Dissolve Room,
/// Cancel WorkOrder, or subprocess crash), the pending UI card is removed immediately and
/// can never linger as a zombie prompt.
struct PendingInteractionGuard {
    state: Arc<StdMutex<HubState>>,
    events: Arc<dyn EventBus>,
    request_id: String,
    armed: bool,
}

impl Drop for PendingInteractionGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let removed = self
            .state
            .lock()
            .ok()
            .and_then(|mut st| st.pending.remove(&self.request_id))
            .is_some();
        if removed {
            self.events.emit(DomainEvent::RuntimeInteractionResolved {
                request_id: self.request_id.clone(),
                decision: "cancelled".to_string(),
            });
        }
    }
}

/// Application-layer suspend/resume broker bridging bidirectional CLI/ACP runtime requests
/// (`Approval` and `UserInput`) to One's unified IPC & EventBus without coupling any adapter
/// to frontend or Tauri state.
#[derive(Clone)]
pub struct RuntimeInteractionHub {
    state: Arc<StdMutex<HubState>>,
    events: Arc<dyn EventBus>,
}

impl RuntimeInteractionHub {
    pub fn new(events: Arc<dyn EventBus>) -> Self {
        Self {
            state: Arc::new(StdMutex::new(HubState {
                pending: HashMap::new(),
                session_grants: HashSet::new(),
            })),
            events,
        }
    }

    /// Snapshot all currently pending runtime interaction cards (used on bootstrap / refresh).
    pub fn list_pending(&self) -> Vec<RuntimeInteractionRequest> {
        let Ok(st) = self.state.lock() else {
            return Vec::new();
        };
        let mut out: Vec<RuntimeInteractionRequest> =
            st.pending.values().map(|e| e.request.clone()).collect();
        out.sort_by_key(|r| r.created_at_ms);
        out
    }

    /// Resolve a pending interaction with the user's decision and wake the suspended CLI turn.
    pub fn respond(
        &self,
        request_id: &str,
        response: RuntimeInteractionResponse,
    ) -> AppResult<bool> {
        let trimmed = request_id.trim();
        if trimmed.is_empty() {
            return Err(AppError::invalid("interaction.not_found"));
        }
        let decision_str = response.decision.as_str().to_string();

        let (mut entry, auto_resolved) = {
            let mut st = self
                .state
                .lock()
                .map_err(|_| AppError::internal("interaction hub lock poisoned"))?;
            let Some(entry) = st.pending.remove(trimmed) else {
                return Err(AppError::not_found("interaction.not_found"));
            };

            // When the user clicks `AllowSession`, atomically persist the in-memory session grant
            // and drain any concurrently pending sibling approval cards for the exact same
            // `(scope, category)` so they resolve immediately too.
            let mut auto_resolved: Vec<(String, Option<oneshot::Sender<RuntimeInteractionResponse>>)> =
                Vec::new();
            if response.decision == ApprovalDecision::AllowSession {
                if let Some(key) = SessionGrantKey::from_request(&entry.request) {
                    st.session_grants.insert(key.clone());
                    let sibling_ids: Vec<String> = st
                        .pending
                        .iter()
                        .filter(|(_, e)| {
                            SessionGrantKey::from_request(&e.request).as_ref() == Some(&key)
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in sibling_ids {
                        if let Some(mut sib) = st.pending.remove(&id) {
                            auto_resolved.push((id, sib.tx.take()));
                        }
                    }
                }
            }
            (entry, auto_resolved)
        };

        if let Some(tx) = entry.tx.take() {
            let _ = tx.send(response);
        }
        self.events.emit(DomainEvent::RuntimeInteractionResolved {
            request_id: trimmed.to_string(),
            decision: decision_str,
        });

        for (id, tx) in auto_resolved {
            if let Some(sender) = tx {
                let _ = sender.send(RuntimeInteractionResponse {
                    decision: ApprovalDecision::AllowSession,
                    answers: HashMap::new(),
                    note: String::new(),
                });
            }
            self.events.emit(DomainEvent::RuntimeInteractionResolved {
                request_id: id,
                decision: ApprovalDecision::AllowSession.as_str().to_string(),
            });
        }

        Ok(true)
    }

    /// Proactively cancel any pending prompts tied to `room_id` and clear its in-memory session grants.
    pub fn cancel_for_room(&self, room_id: &str) -> usize {
        self.cancel_matching_with_grants(
            |req| req.room_id == room_id && req.order_id.is_empty(),
            |k| !matches!(&k.scope, SessionGrantScope::RoomAgent { room_id: r, .. } if r == room_id),
        )
    }

    /// Clear in-memory session grants for a single member in a room (e.g. on session reset or removal).
    pub fn clear_room_agent_grants(&self, room_id: &str, agent_id: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.session_grants.retain(|k| {
                !matches!(
                    &k.scope,
                    SessionGrantScope::RoomAgent {
                        room_id: r,
                        agent_id: a
                    } if r == room_id && a == agent_id
                )
            });
        }
    }

    /// Proactively cancel any pending prompts tied to `order_id` and clear its in-memory session grants.
    pub fn cancel_for_order(&self, order_id: &str) -> usize {
        self.cancel_matching_with_grants(
            |req| req.order_id == order_id,
            |k| !matches!(&k.scope, SessionGrantScope::WorkUnit { order_id: o, .. } if o == order_id),
        )
    }

    /// Clear in-memory session grants for a WorkOrder once it finishes or is cleaned up.
    pub fn clear_order_grants(&self, order_id: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.session_grants.retain(|k| {
                !matches!(&k.scope, SessionGrantScope::WorkUnit { order_id: o, .. } if o == order_id)
            });
        }
    }

    /// Clear in-memory session grants for an agent (e.g. when its sandbox mode or provider changes).
    pub fn clear_agent_grants(&self, agent_id: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.session_grants.retain(|k| match &k.scope {
                SessionGrantScope::WorkUnit { agent_id: a, .. } => a != agent_id,
                SessionGrantScope::RoomAgent { agent_id: a, .. } => a != agent_id,
            });
        }
    }

    /// Proactively cancel any pending prompts tied to `agent_id` and clear its in-memory session grants.
    pub fn cancel_for_agent(&self, agent_id: &str) -> usize {
        self.cancel_matching_with_grants(
            |req| req.agent_id == agent_id,
            |k| match &k.scope {
                SessionGrantScope::WorkUnit { agent_id: a, .. } => a != agent_id,
                SessionGrantScope::RoomAgent { agent_id: a, .. } => a != agent_id,
            },
        )
    }

    fn cancel_matching_with_grants<F, G>(&self, pending_predicate: F, retain_grant: G) -> usize
    where
        F: Fn(&RuntimeInteractionRequest) -> bool,
        G: Fn(&SessionGrantKey) -> bool,
    {
        let mut cancelled_ids: Vec<(String, Option<oneshot::Sender<RuntimeInteractionResponse>>)> =
            Vec::new();
        if let Ok(mut st) = self.state.lock() {
            st.session_grants.retain(|k| retain_grant(k));
            let ids: Vec<String> = st
                .pending
                .iter()
                .filter(|(_, e)| pending_predicate(&e.request))
                .map(|(k, _)| k.clone())
                .collect();
            for id in ids {
                if let Some(mut entry) = st.pending.remove(&id) {
                    cancelled_ids.push((id, entry.tx.take()));
                }
            }
        }
        let count = cancelled_ids.len();
        for (id, tx) in cancelled_ids {
            if let Some(sender) = tx {
                let _ = sender.send(RuntimeInteractionResponse::deny("Cancelled"));
            }
            self.events.emit(DomainEvent::RuntimeInteractionResolved {
                request_id: id,
                decision: "cancelled".to_string(),
            });
        }
        count
    }
}

impl RuntimeInteractionHandler for RuntimeInteractionHub {
    fn request<'a>(&'a self, req: RuntimeInteractionRequest) -> RuntimeInteractionFuture<'a> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            let req_id = req.request_id.clone();
            {
                let Ok(mut st) = self.state.lock() else {
                    return RuntimeInteractionResponse::deny("Interaction hub unavailable");
                };
                if let Some(key) = SessionGrantKey::from_request(&req) {
                    if st.session_grants.contains(&key) {
                        return RuntimeInteractionResponse {
                            decision: ApprovalDecision::AllowSession,
                            answers: HashMap::new(),
                            note: String::new(),
                        };
                    }
                }
                st.pending.insert(
                    req_id.clone(),
                    PendingEntry {
                        request: req.clone(),
                        tx: Some(tx),
                    },
                );
            }
            self.events.emit(DomainEvent::RuntimeInteractionOpened {
                interaction: req,
            });

            let mut guard = PendingInteractionGuard {
                state: self.state.clone(),
                events: self.events.clone(),
                request_id: req_id,
                armed: true,
            };

            let resp = match rx.await {
                Ok(r) => r,
                Err(_) => RuntimeInteractionResponse::deny("Interaction cancelled"),
            };
            guard.armed = false;
            resp
        })
    }
}
