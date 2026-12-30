use tauri::State;

use crate::application::AppServices;
use crate::domain::cloud_auth::{
    CloudAuthState, CloudTeam, CloudTeamInvite, CloudTeamMember, CreateInviteInput,
    CreateTeamInput, HealthResponse, JoinTeamInput, OtpRequestResponse, RequestCloudOtpInput,
    TeamWorkspaceSnapshot, UpdateProfileInput, UpdateTeamInput, UpdateTeamMemberRoleInput,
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

// ── Phase 2: Teams, Invites & Member Directory ───────────────────────────────

#[tauri::command]
pub async fn cmd_cloud_get_team_snapshot(
    services: State<'_, AppServices>,
) -> AppResult<TeamWorkspaceSnapshot> {
    services.cloud_teams.get_snapshot().await
}

#[tauri::command]
pub async fn cmd_cloud_create_team(
    services: State<'_, AppServices>,
    input: CreateTeamInput,
) -> AppResult<CloudTeam> {
    services.cloud_teams.create_team(&input).await
}

#[tauri::command]
pub async fn cmd_cloud_update_team(
    services: State<'_, AppServices>,
    team_id: String,
    input: UpdateTeamInput,
) -> AppResult<CloudTeam> {
    services.cloud_teams.update_team(&team_id, &input).await
}

#[tauri::command]
pub async fn cmd_cloud_delete_team(
    services: State<'_, AppServices>,
    team_id: String,
) -> AppResult<()> {
    services.cloud_teams.delete_team(&team_id).await
}

#[tauri::command]
pub async fn cmd_cloud_list_team_invites(
    services: State<'_, AppServices>,
    team_id: String,
) -> AppResult<Vec<CloudTeamInvite>> {
    services.cloud_teams.list_invites(&team_id).await
}

#[tauri::command]
pub async fn cmd_cloud_create_team_invite(
    services: State<'_, AppServices>,
    team_id: String,
    input: Option<CreateInviteInput>,
) -> AppResult<CloudTeamInvite> {
    services
        .cloud_teams
        .create_invite(&team_id, &input.unwrap_or_default())
        .await
}

#[tauri::command]
pub async fn cmd_cloud_revoke_team_invite(
    services: State<'_, AppServices>,
    team_id: String,
    invite_id: String,
) -> AppResult<()> {
    services
        .cloud_teams
        .revoke_invite(&team_id, &invite_id)
        .await
}

#[tauri::command]
pub async fn cmd_cloud_join_team(
    services: State<'_, AppServices>,
    input: JoinTeamInput,
) -> AppResult<CloudTeam> {
    services.cloud_teams.join_team(&input).await
}

#[tauri::command]
pub async fn cmd_cloud_list_team_members(
    services: State<'_, AppServices>,
    team_id: String,
) -> AppResult<Vec<CloudTeamMember>> {
    services.cloud_teams.list_members(&team_id).await
}

#[tauri::command]
pub async fn cmd_cloud_update_team_member_role(
    services: State<'_, AppServices>,
    team_id: String,
    user_id: String,
    input: UpdateTeamMemberRoleInput,
) -> AppResult<Vec<CloudTeamMember>> {
    services
        .cloud_teams
        .update_member_role(&team_id, &user_id, &input)
        .await
}

#[tauri::command]
pub async fn cmd_cloud_remove_team_member(
    services: State<'_, AppServices>,
    team_id: String,
    user_id: String,
) -> AppResult<()> {
    services
        .cloud_teams
        .remove_member(&team_id, &user_id)
        .await
}
