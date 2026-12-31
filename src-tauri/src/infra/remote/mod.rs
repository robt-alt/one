pub mod auth;
pub mod core_discovery;
pub mod cors;
pub mod edge_manager;
pub mod local_channel;
pub mod node_client;
pub mod node_hub;
pub mod node_protocol;
pub mod qr_svg;
pub mod rpc_dispatch;
pub mod server;
pub mod static_files;
pub mod tunnel;
pub mod upload_guard;
pub mod ws_bus;
pub mod ws_protocol;

use serde::Serialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

use crate::domain::remote::{
    JoinHubClusterInput, RemoteEdgeWorkerStatus, RemoteNodeInfo, RemoteTunnelStatus,
    SaveNamedTunnelConfigInput,
};
use crate::infra::remote::auth::{RemoteAuthManager, RemoteDeviceInfo, RemotePairingOffer};
use crate::infra::remote::edge_manager::ManagedEdgeWorker;
use crate::infra::remote::node_hub::NodeHub;
use crate::infra::remote::tunnel::ManagedTunnelManager;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use crate::shared::error::AppResult;

pub const DEFAULT_REMOTE_GATEWAY_PORT: u16 = 18765;

#[derive(Debug, Clone, Serialize)]
pub struct RemoteGatewayStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    pub local_url: String,
    pub node_id: String,
    pub node_name: String,
    pub ws_clients: usize,
    pub has_spa_dist: bool,
    pub paired_devices: Vec<RemoteDeviceInfo>,
    pub tunnel: RemoteTunnelStatus,
    pub nodes: Vec<RemoteNodeInfo>,
    pub edge_worker: RemoteEdgeWorkerStatus,
}

/// Thread-safe handle managed by Tauri (or standalone `one-daemon`) exposing live gateway status,
/// managed `cloudflared` tunnel lifecycle, multi-machine `NodeHub`, embedded `ManagedEdgeWorker`,
/// QR pairing, and clean shutdown.
#[derive(Clone)]
pub struct RemoteGatewayHandle {
    auth: Arc<RemoteAuthManager>,
    ws_bus: BroadcastEventBus,
    tunnel: ManagedTunnelManager,
    node_hub: NodeHub,
    edge_worker: ManagedEdgeWorker,
    bound_addr: Arc<Mutex<Option<SocketAddr>>>,
    has_spa_dist: bool,
    shutdown_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl RemoteGatewayHandle {
    pub fn new(
        auth: Arc<RemoteAuthManager>,
        ws_bus: BroadcastEventBus,
        tunnel: ManagedTunnelManager,
        node_hub: NodeHub,
        edge_worker: ManagedEdgeWorker,
        has_spa_dist: bool,
    ) -> Self {
        Self {
            auth,
            ws_bus,
            tunnel,
            node_hub,
            edge_worker,
            bound_addr: Arc::new(Mutex::new(None)),
            has_spa_dist,
            shutdown_tx: Arc::new(Mutex::new(None)),
        }
    }

    pub fn mark_started(&self, addr: SocketAddr, tx: oneshot::Sender<()>) {
        *self.bound_addr.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
        *self.shutdown_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub fn auth(&self) -> &Arc<RemoteAuthManager> {
        &self.auth
    }

    pub fn ws_bus(&self) -> BroadcastEventBus {
        self.ws_bus.clone()
    }

    pub fn tunnel(&self) -> &ManagedTunnelManager {
        &self.tunnel
    }

    pub fn node_hub(&self) -> &NodeHub {
        &self.node_hub
    }

    pub fn bound_port(&self) -> u16 {
        self.bound_addr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|a| a.port())
            .unwrap_or(0)
    }

    pub fn status(&self) -> AppResult<RemoteGatewayStatus> {
        let addr = *self.bound_addr.lock().unwrap_or_else(|e| e.into_inner());
        let (running, host, port, local_url) = match addr {
            Some(a) => (
                true,
                a.ip().to_string(),
                a.port(),
                format!("http://127.0.0.1:{}", a.port()),
            ),
            None => (false, "127.0.0.1".to_string(), 0, String::new()),
        };
        let paired_devices = self.auth.list_devices()?;
        let tunnel = self.tunnel.status();
        let nodes = self.node_hub.list_nodes(Vec::new());
        let edge_worker = self.edge_worker.status();
        Ok(RemoteGatewayStatus {
            running,
            host,
            port,
            local_url,
            node_id: self.auth.node_id().to_string(),
            node_name: self.auth.node_name().to_string(),
            ws_clients: self.ws_bus.receiver_count(),
            has_spa_dist: self.has_spa_dist,
            paired_devices,
            tunnel,
            nodes,
            edge_worker,
        })
    }

    pub fn edge_worker_status(&self) -> RemoteEdgeWorkerStatus {
        self.edge_worker.status()
    }

    pub async fn join_hub_cluster(
        &self,
        input: JoinHubClusterInput,
    ) -> AppResult<RemoteEdgeWorkerStatus> {
        self.edge_worker.join(input).await
    }

    pub fn leave_hub_cluster(&self) -> AppResult<RemoteEdgeWorkerStatus> {
        self.edge_worker.leave()
    }

    pub fn start_edge_worker_if_joined(&self) {
        self.edge_worker.start_if_joined();
    }

    pub fn list_nodes(&self, local_providers: Vec<String>) -> Vec<RemoteNodeInfo> {
        self.node_hub.list_nodes(local_providers)
    }

    pub fn remove_node(&self, node_id: &str) -> AppResult<bool> {
        self.node_hub.remove_node(node_id)
    }

    pub fn tunnel_status(&self) -> RemoteTunnelStatus {
        self.tunnel.status()
    }

    pub fn start_tunnel(&self, mode: Option<&str>) -> AppResult<RemoteTunnelStatus> {
        self.tunnel.start(self.bound_port(), mode)
    }

    pub fn start_tunnel_if_auto_enabled(&self) {
        let port = self.bound_port();
        if port > 0 {
            self.tunnel.start_if_auto_enabled(port);
        }
    }

    pub fn stop_tunnel(&self) -> RemoteTunnelStatus {
        self.tunnel.stop()
    }

    pub fn save_named_tunnel_config(
        &self,
        input: &SaveNamedTunnelConfigInput,
    ) -> AppResult<RemoteTunnelStatus> {
        self.tunnel.save_named_config(input)
    }

    pub fn create_pairing_offer(&self, public_base_url: Option<&str>) -> RemotePairingOffer {
        let active_tunnel = self.tunnel.active_public_url();
        let fallback = active_tunnel.unwrap_or_else(|| {
            self.bound_addr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .map(|a| format!("http://127.0.0.1:{}", a.port()))
                .unwrap_or_else(|| format!("http://127.0.0.1:{DEFAULT_REMOTE_GATEWAY_PORT}"))
        });
        let target = public_base_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&fallback);
        self.auth.create_pairing_offer(target)
    }

    pub fn revoke_device(&self, device_id: &str) -> AppResult<bool> {
        self.auth.revoke_device(device_id)
    }

    pub fn shutdown(&self) {
        self.edge_worker.shutdown();
        self.tunnel.shutdown_blocking();
        if let Some(tx) = self
            .shutdown_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
        *self.bound_addr.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Resolve the default desktop data directory identically to Tauri's `com.one.desktop` app_data_dir
/// so standalone `one-daemon` shares the exact same SQLite database and uploads with One Desktop.
pub fn default_daemon_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        dirs::data_dir()
            .unwrap_or_else(|| crate::shared::paths::home_dir().join("Library/Application Support"))
            .join("com.one.desktop")
    }
    #[cfg(target_os = "windows")]
    {
        dirs::data_dir()
            .unwrap_or_else(|| crate::shared::paths::home_dir().join("AppData/Roaming"))
            .join("com.one.desktop")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        dirs::data_dir()
            .unwrap_or_else(|| crate::shared::paths::home_dir().join(".local/share"))
            .join("com.one.desktop")
    }
}
