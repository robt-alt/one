use tauri::State;

use crate::application::AppServices;
use crate::domain::cloud_auth::{
    CloudAuthState, HealthResponse, OtpRequestResponse, RequestCloudOtpInput, UpdateProfileInput,
    UserSessionInfo, VerifyCloudOtpInput,
};
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_get_cloud_auth_state(
    services: State<'_, AppServices>,
) -> AppResult<CloudAuthState> {
    Ok(services.cloud_auth.get_state())
}

#[tauri::command]
pub async fn cmd_probe_team_server(
    services: State<'_, AppServices>,
    server_url: String,
) -> AppResult<HealthResponse> {
    services.cloud_auth.probe_server(&server_url).await
}

#[tauri::command]
pub async fn cmd_request_cloud_otp(
    services: State<'_, AppServices>,
    input: RequestCloudOtpInput,
) -> AppResult<OtpRequestResponse> {
    services.cloud_auth.request_otp(&input).await
}

#[tauri::command]
pub async fn cmd_verify_cloud_otp(
    services: State<'_, AppServices>,
    input: VerifyCloudOtpInput,
) -> AppResult<CloudAuthState> {
    services.cloud_auth.verify_otp(&input).await
}

#[tauri::command]
pub async fn cmd_refresh_cloud_session(
    services: State<'_, AppServices>,
) -> AppResult<CloudAuthState> {
    services.cloud_auth.refresh_session().await
}

#[tauri::command]
pub async fn cmd_update_cloud_profile(
    services: State<'_, AppServices>,
    input: UpdateProfileInput,
) -> AppResult<CloudAuthState> {
    services.cloud_auth.update_profile(&input).await
}

#[tauri::command]
pub async fn cmd_list_cloud_sessions(
    services: State<'_, AppServices>,
) -> AppResult<Vec<UserSessionInfo>> {
    services.cloud_auth.list_sessions().await
}

#[tauri::command]
pub async fn cmd_revoke_cloud_session(
    services: State<'_, AppServices>,
    session_id: String,
) -> AppResult<CloudAuthState> {
    services.cloud_auth.revoke_session(&session_id).await
}

#[tauri::command]
pub async fn cmd_cloud_logout(services: State<'_, AppServices>) -> AppResult<CloudAuthState> {
    services.cloud_auth.logout().await
}
