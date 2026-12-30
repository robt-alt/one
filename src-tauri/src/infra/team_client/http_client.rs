use std::time::Duration;

use one_team_protocol::{
    ApiErrorEnvelope, AuthTokensResponse, CloudTeam, CloudTeamInvite, CloudTeamMember, CloudUser,
    CreateInviteInput, CreateTeamInput, HealthResponse, JoinTeamInput, OtpRequestInput,
    OtpRequestResponse, OtpVerifyInput, RefreshTokenInput, TeamWorkspaceSnapshot,
    UpdateProfileInput, UpdateTeamInput, UpdateTeamMemberRoleInput, UserSessionInfo,
};
use serde::de::DeserializeOwned;

use crate::shared::error::{AppError, AppResult};

#[derive(Clone)]
pub struct TeamServerHttpClient {
    client: reqwest::Client,
}

impl Default for TeamServerHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl TeamServerHttpClient {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }

    pub fn normalize_server_url(raw: &str) -> AppResult<String> {
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(AppError::invalid("cloud.server_url_required"));
        }
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return Err(AppError::invalid("cloud.server_url_invalid"));
        }
        let host_part = trimmed
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or("");
        if host_part.is_empty() || host_part.contains(char::is_whitespace) {
            return Err(AppError::invalid("cloud.server_url_invalid"));
        }
        Ok(trimmed.to_string())
    }

    pub async fn probe_health(&self, server_url: &str) -> AppResult<HealthResponse> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .get(format!("{base}/api/v1/health"))
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn request_otp(
        &self,
        server_url: &str,
        email: &str,
    ) -> AppResult<OtpRequestResponse> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .post(format!("{base}/api/v1/auth/otp/request"))
            .json(&OtpRequestInput {
                email: email.trim().to_string(),
            })
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn verify_otp(
        &self,
        server_url: &str,
        input: &OtpVerifyInput,
    ) -> AppResult<AuthTokensResponse> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .post(format!("{base}/api/v1/auth/otp/verify"))
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn refresh_tokens(
        &self,
        server_url: &str,
        refresh_token: &str,
    ) -> AppResult<AuthTokensResponse> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .post(format!("{base}/api/v1/auth/refresh"))
            .json(&RefreshTokenInput {
                refresh_token: refresh_token.to_string(),
            })
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn logout(&self, server_url: &str, access_token: &str) -> AppResult<()> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .post(format!("{base}/api/v1/auth/logout"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        let _: serde_json::Value = decode_response(resp).await?;
        Ok(())
    }

    pub async fn get_me(&self, server_url: &str, access_token: &str) -> AppResult<CloudUser> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .get(format!("{base}/api/v1/me"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn update_me(
        &self,
        server_url: &str,
        access_token: &str,
        input: &UpdateProfileInput,
    ) -> AppResult<CloudUser> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .patch(format!("{base}/api/v1/me"))
            .bearer_auth(access_token)
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn list_sessions(
        &self,
        server_url: &str,
        access_token: &str,
    ) -> AppResult<Vec<UserSessionInfo>> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .get(format!("{base}/api/v1/me/sessions"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn revoke_session(
        &self,
        server_url: &str,
        access_token: &str,
        session_id: &str,
    ) -> AppResult<()> {
        let base = Self::normalize_server_url(server_url)?;
        let clean_sid = session_id.trim();
        let resp = self
            .client
            .delete(format!("{base}/api/v1/me/sessions/{clean_sid}"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        let _: serde_json::Value = decode_response(resp).await?;
        Ok(())
    }

    // ── Phase 2: Teams, Invites & Members ──────────────────────────────────

    pub async fn get_team_snapshot(
        &self,
        server_url: &str,
        access_token: &str,
    ) -> AppResult<TeamWorkspaceSnapshot> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .get(format!("{base}/api/v1/teams/snapshot"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn create_team(
        &self,
        server_url: &str,
        access_token: &str,
        input: &CreateTeamInput,
    ) -> AppResult<CloudTeam> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .post(format!("{base}/api/v1/teams"))
            .bearer_auth(access_token)
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn update_team(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
        input: &UpdateTeamInput,
    ) -> AppResult<CloudTeam> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let resp = self
            .client
            .patch(format!("{base}/api/v1/teams/{tid}"))
            .bearer_auth(access_token)
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn delete_team(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
    ) -> AppResult<()> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let resp = self
            .client
            .delete(format!("{base}/api/v1/teams/{tid}"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        let _: serde_json::Value = decode_response(resp).await?;
        Ok(())
    }

    pub async fn list_team_invites(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
    ) -> AppResult<Vec<CloudTeamInvite>> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let resp = self
            .client
            .get(format!("{base}/api/v1/teams/{tid}/invites"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn create_team_invite(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
        input: &CreateInviteInput,
    ) -> AppResult<CloudTeamInvite> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let resp = self
            .client
            .post(format!("{base}/api/v1/teams/{tid}/invites"))
            .bearer_auth(access_token)
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn revoke_team_invite(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
        invite_id: &str,
    ) -> AppResult<()> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let iid = invite_id.trim();
        let resp = self
            .client
            .delete(format!("{base}/api/v1/teams/{tid}/invites/{iid}"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        let _: serde_json::Value = decode_response(resp).await?;
        Ok(())
    }

    pub async fn join_team(
        &self,
        server_url: &str,
        access_token: &str,
        input: &JoinTeamInput,
    ) -> AppResult<CloudTeam> {
        let base = Self::normalize_server_url(server_url)?;
        let resp = self
            .client
            .post(format!("{base}/api/v1/teams/join"))
            .bearer_auth(access_token)
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn list_team_members(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
    ) -> AppResult<Vec<CloudTeamMember>> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let resp = self
            .client
            .get(format!("{base}/api/v1/teams/{tid}/members"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn update_team_member_role(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
        target_user_id: &str,
        input: &UpdateTeamMemberRoleInput,
    ) -> AppResult<Vec<CloudTeamMember>> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let uid = target_user_id.trim();
        let resp = self
            .client
            .patch(format!("{base}/api/v1/teams/{tid}/members/{uid}"))
            .bearer_auth(access_token)
            .json(input)
            .send()
            .await
            .map_err(map_network_err)?;
        decode_response(resp).await
    }

    pub async fn remove_team_member(
        &self,
        server_url: &str,
        access_token: &str,
        team_id: &str,
        target_user_id: &str,
    ) -> AppResult<()> {
        let base = Self::normalize_server_url(server_url)?;
        let tid = team_id.trim();
        let uid = target_user_id.trim();
        let resp = self
            .client
            .delete(format!("{base}/api/v1/teams/{tid}/members/{uid}"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(map_network_err)?;
        let _: serde_json::Value = decode_response(resp).await?;
        Ok(())
    }
}

fn map_network_err(err: reqwest::Error) -> AppError {
    AppError::with_detail("cloud.server_unreachable", err.to_string())
}

async fn decode_response<T: DeserializeOwned>(resp: reqwest::Response) -> AppResult<T> {
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(map_network_err)?;
    if status.is_success() {
        return serde_json::from_slice::<T>(&bytes)
            .map_err(|e| AppError::with_detail("cloud.invalid_response", e.to_string()));
    }
    if let Ok(env) = serde_json::from_slice::<ApiErrorEnvelope>(&bytes) {
        let mut err = AppError::with_detail(env.code, env.message);
        err.params = env.params;
        return Err(err);
    }
    let body_text = String::from_utf8_lossy(&bytes).trim().to_string();
    Err(AppError::with_detail(
        "cloud.request_failed",
        format!("HTTP {} {}", status.as_u16(), body_text),
    ))
}
