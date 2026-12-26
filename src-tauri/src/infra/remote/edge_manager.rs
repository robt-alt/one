use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

use crate::application::AppServices;
use crate::domain::remote::{JoinHubClusterInput, RemoteEdgeWorkerStatus};
use crate::infra::remote::auth::resolve_node_identity;
use crate::infra::remote::node_client::{
    delete_edge_join_credentials, load_edge_join_credentials, pair_edge_with_hub,
    run_edge_node_loop_with_status, save_edge_join_credentials, EdgeJoinCredentials,
    EdgeLoopEvent,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::runtime::spawn_bg;
use crate::shared::time::now_epoch;

/// Managed embedded Edge Worker inside the One Desktop app (and Hub daemon) so non-technical users
/// can join a secondary computer into another Hub cluster in 2 clicks with zero terminal commands.
/// Persists credentials in `edge_join.json` and auto-reconnects silently on every app launch.
#[derive(Clone)]
pub struct ManagedEdgeWorker {
    services: AppServices,
    event_bus: Arc<dyn EventBus>,
    status: Arc<Mutex<RemoteEdgeWorkerStatus>>,
    shutdown_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl ManagedEdgeWorker {
    pub fn new(services: AppServices, event_bus: Arc<dyn EventBus>) -> Self {
        let (node_id, detected_name) = resolve_node_identity(&services.paths.data_dir);
        let saved = load_edge_join_credentials(&services.paths.data_dir);
        let init_status = match saved {
            Some(c) => RemoteEdgeWorkerStatus {
                state: "connecting".to_string(),
                hub_url: c.hub_url,
                hub_name: c.hub_name,
                node_id,
                node_name: if c.node_name.trim().is_empty() {
                    detected_name
                } else {
                    c.node_name
                },
                providers: Vec::new(),
                last_error: String::new(),
                connected_at: 0.0,
            },
            None => RemoteEdgeWorkerStatus {
                state: "disconnected".to_string(),
                hub_url: String::new(),
                hub_name: String::new(),
                node_id,
                node_name: detected_name,
                providers: Vec::new(),
                last_error: String::new(),
                connected_at: 0.0,
            },
        };
        Self {
            services,
            event_bus,
            status: Arc::new(Mutex::new(init_status)),
            shutdown_tx: Arc::new(Mutex::new(None)),
        }
    }

    pub fn status(&self) -> RemoteEdgeWorkerStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Auto-reconnect silently on startup if this machine previously joined a Hub cluster.
    pub fn start_if_joined(&self) {
        if let Some(creds) = load_edge_join_credentials(&self.services.paths.data_dir) {
            self.spawn_worker(creds);
        }
    }

    /// Parse a 1-click invite string (or explicit URL + code), pair with the remote Hub,
    /// persist credentials, and start the embedded Edge Worker background loop.
    pub async fn join(&self, input: JoinHubClusterInput) -> AppResult<RemoteEdgeWorkerStatus> {
        let (hub_url, pairing_code) = parse_cluster_invite(&input)?;
        let (node_id, detected_name) = resolve_node_identity(&self.services.paths.data_dir);
        let effective_name = if input.node_name.trim().is_empty() {
            detected_name
        } else {
            input.node_name.trim().to_string()
        };

        let creds = pair_edge_with_hub(&hub_url, &pairing_code, &effective_name).await?;
        save_edge_join_credentials(&self.services.paths.data_dir, &creds)?;

        {
            let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
            st.state = "connecting".to_string();
            st.hub_url = creds.hub_url.clone();
            st.hub_name = creds.hub_name.clone();
            st.node_id = node_id;
            st.node_name = creds.node_name.clone();
            st.last_error.clear();
            st.connected_at = 0.0;
        }
        self.emit_current_status();
        self.spawn_worker(creds);
        Ok(self.status())
    }

    /// Disconnect from the Hub cluster and delete saved credentials so this machine will not auto-rejoin.
    pub fn leave(&self) -> AppResult<RemoteEdgeWorkerStatus> {
        self.stop_worker_task();
        delete_edge_join_credentials(&self.services.paths.data_dir)?;
        let (node_id, detected_name) = resolve_node_identity(&self.services.paths.data_dir);
        {
            let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
            st.state = "disconnected".to_string();
            st.hub_url.clear();
            st.hub_name.clear();
            st.node_id = node_id;
            st.node_name = detected_name;
            st.providers.clear();
            st.last_error.clear();
            st.connected_at = 0.0;
        }
        self.emit_current_status();
        Ok(self.status())
    }

    /// Stop background worker cleanly on app exit without erasing saved credentials.
    pub fn shutdown(&self) {
        self.stop_worker_task();
    }

    fn stop_worker_task(&self) {
        if let Some(tx) = self
            .shutdown_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
    }

    fn spawn_worker(&self, creds: EdgeJoinCredentials) {
        self.stop_worker_task();
        let (tx, rx) = oneshot::channel::<()>();
        *self.shutdown_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);

        let services = self.services.clone();
        let status_arc = self.status.clone();
        let event_bus = self.event_bus.clone();
        let hub_url_for_cb = creds.hub_url.clone();

        let cb = Arc::new(move |ev: EdgeLoopEvent| {
            let next = {
                let mut st = status_arc.lock().unwrap_or_else(|e| e.into_inner());
                if st.hub_url != hub_url_for_cb {
                    return;
                }
                match ev {
                    EdgeLoopEvent::Connecting => {
                        if st.state != "connected" {
                            st.state = "connecting".to_string();
                        }
                    }
                    EdgeLoopEvent::Connected {
                        hub_name,
                        providers,
                    } => {
                        st.state = "connected".to_string();
                        if !hub_name.trim().is_empty() {
                            st.hub_name = hub_name;
                        }
                        st.providers = providers;
                        st.last_error.clear();
                        st.connected_at = now_epoch();
                    }
                    EdgeLoopEvent::Disconnected { error } => {
                        st.state = "error".to_string();
                        st.last_error = error;
                    }
                }
                st.clone()
            };
            event_bus.emit(DomainEvent::RemoteEdgeStatusChanged { status: next });
        });

        spawn_bg(async move {
            run_edge_node_loop_with_status(creds, services, None, Some(cb), rx).await;
        });
    }

    fn emit_current_status(&self) {
        let snapshot = self.status();
        self.event_bus
            .emit(DomainEvent::RemoteEdgeStatusChanged { status: snapshot });
    }
}

/// Smartly extract `(hub_url, pairing_code)` from any beginner-pasted invite format:
/// - `one://join?hub=https%3A%2F%2Fxxx.trycloudflare.com&code=AW6P-PDFH`
/// - `https://xxx.trycloudflare.com/#pair=AW6P-PDFH`
/// - `one-daemon --join https://xxx.trycloudflare.com --code AW6P-PDFH`
/// - Explicit `hub_url` + `pairing_code` fields
pub fn parse_cluster_invite(input: &JoinHubClusterInput) -> AppResult<(String, String)> {
    let raw = input.invite.trim();
    if !raw.is_empty() {
        // Format 1: `one://join?hub=...&code=...`
        if raw.to_ascii_lowercase().starts_with("one://") {
            let query = raw.split_once('?').map(|(_, q)| q).unwrap_or("");
            let mut hub = String::new();
            let mut code = String::new();
            for pair in query.split('&') {
                let Some((k, v)) = pair.split_once('=') else {
                    continue;
                };
                let decoded = percent_decode(v);
                match k.trim() {
                    "hub" | "url" | "server" => hub = decoded,
                    "code" | "pair" => code = decoded,
                    _ => {}
                }
            }
            if !hub.is_empty() && !code.is_empty() {
                return Ok((hub.trim().trim_end_matches('/').to_string(), code.trim().to_string()));
            }
        }

        // Format 2: CLI command `one-daemon --join <URL> --code <CODE>`
        if raw.contains("--join") {
            let tokens: Vec<&str> = raw.split_whitespace().collect();
            let mut hub = String::new();
            let mut code = String::new();
            let mut i = 0;
            while i < tokens.len() {
                match tokens[i] {
                    "--join" => {
                        if let Some(next) = tokens.get(i + 1) {
                            if !next.starts_with("--") {
                                hub = (*next).to_string();
                                i += 1;
                            }
                        }
                    }
                    "--code" => {
                        if let Some(next) = tokens.get(i + 1) {
                            code = (*next).to_string();
                            i += 1;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if !hub.is_empty() && !code.is_empty() {
                return Ok((hub.trim().trim_end_matches('/').to_string(), code.trim().to_string()));
            }
        }

        // Format 3: Mobile pair URL `https://host/#pair=XXXX-XXXX` or `https://host/?pair=XXXX-XXXX`
        if let Some((base_part, frag)) = raw.split_once("#pair=") {
            let code = frag.split('&').next().unwrap_or("").trim();
            let hub = base_part.trim().trim_end_matches('/');
            if !hub.is_empty() && !code.is_empty() {
                return Ok((hub.to_string(), percent_decode(code)));
            }
        }
        if let Some((base_part, q)) = raw.split_once('?') {
            for pair in q.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "pair" || k == "code" {
                        let code = percent_decode(v);
                        let hub = base_part.trim().trim_end_matches('/');
                        if !hub.is_empty() && !code.is_empty() {
                            return Ok((hub.to_string(), code));
                        }
                    }
                }
            }
        }

        return Err(AppError::with_detail(
            "remote.invalid_invite",
            "Could not parse invite code. Paste the full invite code copied from the Hub computer.",
        ));
    }

    let hub = input.hub_url.trim().trim_end_matches('/');
    let code = input.pairing_code.trim();
    if hub.is_empty() || code.is_empty() {
        return Err(AppError::with_detail(
            "remote.invalid_invite",
            "Invite code or Hub URL and pairing code are required.",
        ));
    }
    Ok((hub.to_string(), code.to_string()))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_beginner_invite_formats() {
        let f1 = JoinHubClusterInput {
            invite: "one://join?hub=https%3A%2F%2Fdemo.trycloudflare.com&code=AW6P-PDFH".into(),
            hub_url: String::new(),
            pairing_code: String::new(),
            node_name: String::new(),
        };
        assert_eq!(
            parse_cluster_invite(&f1).unwrap(),
            ("https://demo.trycloudflare.com".into(), "AW6P-PDFH".into())
        );

        let f2 = JoinHubClusterInput {
            invite: "https://demo.trycloudflare.com/#pair=9K2M-ABCD".into(),
            hub_url: String::new(),
            pairing_code: String::new(),
            node_name: String::new(),
        };
        assert_eq!(
            parse_cluster_invite(&f2).unwrap(),
            ("https://demo.trycloudflare.com".into(), "9K2M-ABCD".into())
        );

        let f3 = JoinHubClusterInput {
            invite: "one-daemon --join https://demo.trycloudflare.com --code XY12-ZZ88".into(),
            hub_url: String::new(),
            pairing_code: String::new(),
            node_name: String::new(),
        };
        assert_eq!(
            parse_cluster_invite(&f3).unwrap(),
            ("https://demo.trycloudflare.com".into(), "XY12-ZZ88".into())
        );

        let bad = JoinHubClusterInput {
            invite: "random-garbage".into(),
            hub_url: String::new(),
            pairing_code: String::new(),
            node_name: String::new(),
        };
        assert!(parse_cluster_invite(&bad).is_err());
    }
}
