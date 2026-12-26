use tauri::State;

use crate::domain::remote::{
    JoinHubClusterInput, RemoteEdgeWorkerStatus, RemoteNodeInfo, RemoteTunnelStatus,
    SaveNamedTunnelConfigInput,
};
use crate::infra::remote::auth::RemotePairingOffer;
use crate::infra::remote::{RemoteGatewayHandle, RemoteGatewayStatus};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_get_remote_gateway_status(
    gateway: State<'_, RemoteGatewayHandle>,
) -> AppResult<RemoteGatewayStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || gw.status()).await
}

#[tauri::command]
pub async fn cmd_list_remote_nodes(
    gateway: State<'_, RemoteGatewayHandle>,
) -> AppResult<Vec<RemoteNodeInfo>> {
    let gw = gateway.inner().clone();
    run_blocking(move || Ok(gw.list_nodes(Vec::new()))).await
}

#[tauri::command]
pub async fn cmd_remove_remote_node(
    gateway: State<'_, RemoteGatewayHandle>,
    node_id: String,
) -> AppResult<bool> {
    let gw = gateway.inner().clone();
    run_blocking(move || gw.remove_node(&node_id)).await
}

#[tauri::command]
pub async fn cmd_create_pairing_offer(
    gateway: State<'_, RemoteGatewayHandle>,
    public_base_url: Option<String>,
) -> AppResult<RemotePairingOffer> {
    let gw = gateway.inner().clone();
    run_blocking(move || Ok(gw.create_pairing_offer(public_base_url.as_deref()))).await
}

#[tauri::command]
pub async fn cmd_revoke_remote_device(
    gateway: State<'_, RemoteGatewayHandle>,
    device_id: String,
) -> AppResult<bool> {
    let gw = gateway.inner().clone();
    run_blocking(move || gw.revoke_device(&device_id)).await
}

#[tauri::command]
pub async fn cmd_get_remote_tunnel_status(
    gateway: State<'_, RemoteGatewayHandle>,
) -> AppResult<RemoteTunnelStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || Ok(gw.tunnel_status())).await
}

#[tauri::command]
pub async fn cmd_start_remote_tunnel(
    gateway: State<'_, RemoteGatewayHandle>,
    mode: Option<String>,
) -> AppResult<RemoteTunnelStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || gw.start_tunnel(mode.as_deref())).await
}

#[tauri::command]
pub async fn cmd_stop_remote_tunnel(
    gateway: State<'_, RemoteGatewayHandle>,
) -> AppResult<RemoteTunnelStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || Ok(gw.stop_tunnel())).await
}

#[tauri::command]
pub async fn cmd_save_named_tunnel_config(
    gateway: State<'_, RemoteGatewayHandle>,
    input: SaveNamedTunnelConfigInput,
) -> AppResult<RemoteTunnelStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || gw.save_named_tunnel_config(&input)).await
}

#[tauri::command]
pub async fn cmd_get_edge_worker_status(
    gateway: State<'_, RemoteGatewayHandle>,
) -> AppResult<RemoteEdgeWorkerStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || Ok(gw.edge_worker_status())).await
}

#[tauri::command]
pub async fn cmd_join_hub_cluster(
    gateway: State<'_, RemoteGatewayHandle>,
    input: JoinHubClusterInput,
) -> AppResult<RemoteEdgeWorkerStatus> {
    let gw = gateway.inner().clone();
    gw.join_hub_cluster(input).await
}

#[tauri::command]
pub async fn cmd_leave_hub_cluster(
    gateway: State<'_, RemoteGatewayHandle>,
) -> AppResult<RemoteEdgeWorkerStatus> {
    let gw = gateway.inner().clone();
    run_blocking(move || gw.leave_hub_cluster()).await
}
