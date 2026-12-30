use one_team_protocol::{
    CloudTeam, CloudTeamInvite, CloudTeamMember, CreateInviteInput, CreateTeamInput, JoinTeamInput,
    TeamWorkspaceSnapshot, UpdateTeamInput, UpdateTeamMemberRoleInput,
};

use crate::application::cloud_auth_service::CloudAuthService;
use crate::shared::error::AppResult;

/// Dedicated application service for real multi-user Team CRUD, invite management,
/// and teammate directory sync against `one-server`.
#[derive(Clone)]
pub struct CloudTeamService {
    auth: CloudAuthService,
}

impl CloudTeamService {
    pub fn new(auth: CloudAuthService) -> Self {
        Self { auth }
    }

    pub async fn get_snapshot(&self) -> AppResult<TeamWorkspaceSnapshot> {
        self.auth
            .with_authed_client(|http, base, token| async move {
                http.get_team_snapshot(&base, &token).await
            })
            .await
    }

    pub async fn create_team(&self, input: &CreateTeamInput) -> AppResult<CloudTeam> {
        let payload = input.clone();
        self.auth
            .with_authed_client(|http, base, token| {
                let body = payload.clone();
                async move { http.create_team(&base, &token, &body).await }
            })
            .await
    }

    pub async fn update_team(
        &self,
        team_id: &str,
        input: &UpdateTeamInput,
    ) -> AppResult<CloudTeam> {
        let tid = team_id.to_string();
        let payload = input.clone();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                let body = payload.clone();
                async move { http.update_team(&base, &token, &tid, &body).await }
            })
            .await
    }

    pub async fn delete_team(&self, team_id: &str) -> AppResult<()> {
        let tid = team_id.to_string();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                async move { http.delete_team(&base, &token, &tid).await }
            })
            .await
    }

    pub async fn list_invites(&self, team_id: &str) -> AppResult<Vec<CloudTeamInvite>> {
        let tid = team_id.to_string();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                async move { http.list_team_invites(&base, &token, &tid).await }
            })
            .await
    }

    pub async fn create_invite(
        &self,
        team_id: &str,
        input: &CreateInviteInput,
    ) -> AppResult<CloudTeamInvite> {
        let tid = team_id.to_string();
        let payload = input.clone();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                let body = payload.clone();
                async move { http.create_team_invite(&base, &token, &tid, &body).await }
            })
            .await
    }

    pub async fn revoke_invite(&self, team_id: &str, invite_id: &str) -> AppResult<()> {
        let tid = team_id.to_string();
        let iid = invite_id.to_string();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                let iid = iid.clone();
                async move { http.revoke_team_invite(&base, &token, &tid, &iid).await }
            })
            .await
    }

    pub async fn join_team(&self, input: &JoinTeamInput) -> AppResult<CloudTeam> {
        let payload = input.clone();
        self.auth
            .with_authed_client(|http, base, token| {
                let body = payload.clone();
                async move { http.join_team(&base, &token, &body).await }
            })
            .await
    }

    pub async fn list_members(&self, team_id: &str) -> AppResult<Vec<CloudTeamMember>> {
        let tid = team_id.to_string();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                async move { http.list_team_members(&base, &token, &tid).await }
            })
            .await
    }

    pub async fn update_member_role(
        &self,
        team_id: &str,
        target_user_id: &str,
        input: &UpdateTeamMemberRoleInput,
    ) -> AppResult<Vec<CloudTeamMember>> {
        let tid = team_id.to_string();
        let uid = target_user_id.to_string();
        let payload = input.clone();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                let uid = uid.clone();
                let body = payload.clone();
                async move { http.update_team_member_role(&base, &token, &tid, &uid, &body).await }
            })
            .await
    }

    pub async fn remove_member(&self, team_id: &str, target_user_id: &str) -> AppResult<()> {
        let tid = team_id.to_string();
        let uid = target_user_id.to_string();
        self.auth
            .with_authed_client(|http, base, token| {
                let tid = tid.clone();
                let uid = uid.clone();
                async move { http.remove_team_member(&base, &token, &tid, &uid).await }
            })
            .await
    }
}
