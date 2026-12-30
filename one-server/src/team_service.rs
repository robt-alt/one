use one_team_protocol::{
    CloudTeam, CloudTeamInvite, CloudTeamMember, CreateInviteInput, CreateTeamInput, JoinTeamInput,
    TeamWorkspaceSnapshot, UpdateTeamInput, UpdateTeamMemberRoleInput,
};

use crate::auth_service::AuthenticatedHuman;
use crate::crypto::{random_hex, random_invite_code};
use crate::error::ServerError;
use crate::now_epoch;
use crate::repo::ServerStore;

const DEFAULT_INVITE_TTL_HOURS: i64 = 24 * 7;
const MAX_INVITE_TTL_HOURS: i64 = 24 * 90;

#[derive(Clone)]
pub struct TeamService {
    store: ServerStore,
}

impl TeamService {
    pub fn new(store: ServerStore) -> Self {
        Self { store }
    }

    pub fn list_teams(&self, human: &AuthenticatedHuman) -> Result<Vec<CloudTeam>, ServerError> {
        self.store.list_teams_for_user(&human.user_id, now_epoch())
    }

    pub fn get_snapshot(
        &self,
        human: &AuthenticatedHuman,
    ) -> Result<TeamWorkspaceSnapshot, ServerError> {
        let now = now_epoch();
        let teams = self.store.list_teams_for_user(&human.user_id, now)?;
        let members = self.store.list_all_members_for_user_teams(&human.user_id)?;
        Ok(TeamWorkspaceSnapshot { teams, members })
    }

    pub fn create_team(
        &self,
        human: &AuthenticatedHuman,
        input: &CreateTeamInput,
    ) -> Result<CloudTeam, ServerError> {
        let clean_name = input.name.trim();
        if clean_name.is_empty() {
            return Err(ServerError::bad_request(
                "team.name_required",
                "Team name is required",
            ));
        }
        let name: String = clean_name.chars().take(64).collect();
        let description: String = input.description.trim().chars().take(240).collect();

        let now = now_epoch();
        let team_id = format!("tm_{}", random_hex(8));
        let invite_id = format!("inv_{}", random_hex(8));
        let invite_code = random_invite_code();
        let invite_expires_at = now + (DEFAULT_INVITE_TTL_HOURS as f64) * 3600.0;

        self.store.create_team_with_default_invite(
            &team_id,
            &name,
            &description,
            &human.user_id,
            &invite_id,
            &invite_code,
            invite_expires_at,
            now,
        )
    }

    pub fn update_team(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
        input: &UpdateTeamInput,
    ) -> Result<CloudTeam, ServerError> {
        let role = self.require_team_role(team_id, &human.user_id)?;
        if role != "owner" && role != "admin" {
            return Err(ServerError::forbidden(
                "team.forbidden",
                "Only team owners or admins can update team details",
            ));
        }
        if let Some(ref raw_name) = input.name {
            if raw_name.trim().is_empty() {
                return Err(ServerError::bad_request(
                    "team.name_required",
                    "Team name cannot be empty",
                ));
            }
        }
        let now = now_epoch();
        self.store.update_team(
            team_id,
            input.name.as_deref(),
            input.description.as_deref(),
            now,
        )?;
        self.store
            .get_team_for_user(team_id, &human.user_id, now)?
            .ok_or_else(|| ServerError::not_found("team.not_found", "Team not found"))
    }

    pub fn delete_team(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
    ) -> Result<(), ServerError> {
        let role = self.require_team_role(team_id, &human.user_id)?;
        if role != "owner" {
            return Err(ServerError::forbidden(
                "team.owner_required",
                "Only the team owner can dissolve this team",
            ));
        }
        self.store.delete_team(team_id)?;
        Ok(())
    }

    pub fn list_invites(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
    ) -> Result<Vec<CloudTeamInvite>, ServerError> {
        let role = self.require_team_role(team_id, &human.user_id)?;
        if role != "owner" && role != "admin" {
            return Err(ServerError::forbidden(
                "team.forbidden",
                "Only team owners or admins can view invite codes",
            ));
        }
        self.store.list_team_invites(team_id, now_epoch())
    }

    pub fn create_invite(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
        input: &CreateInviteInput,
    ) -> Result<CloudTeamInvite, ServerError> {
        let role = self.require_team_role(team_id, &human.user_id)?;
        if role != "owner" && role != "admin" {
            return Err(ServerError::forbidden(
                "team.forbidden",
                "Only team owners or admins can create invite codes",
            ));
        }
        let max_uses = input.max_uses.unwrap_or(0).clamp(0, 10_000);
        let ttl_hours = input
            .expires_in_hours
            .unwrap_or(DEFAULT_INVITE_TTL_HOURS)
            .clamp(1, MAX_INVITE_TTL_HOURS);
        let now = now_epoch();
        let invite_id = format!("inv_{}", random_hex(8));
        let code = random_invite_code();
        let expires_at = now + (ttl_hours as f64) * 3600.0;

        self.store.create_team_invite(
            &invite_id,
            team_id,
            &code,
            &human.user_id,
            max_uses,
            expires_at,
            now,
        )
    }

    pub fn revoke_invite(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
        invite_id: &str,
    ) -> Result<(), ServerError> {
        let role = self.require_team_role(team_id, &human.user_id)?;
        if role != "owner" && role != "admin" {
            return Err(ServerError::forbidden(
                "team.forbidden",
                "Only team owners or admins can revoke invite codes",
            ));
        }
        let ok = self
            .store
            .revoke_team_invite(team_id, invite_id.trim(), now_epoch())?;
        if !ok {
            return Err(ServerError::not_found(
                "team.invite_not_found",
                "Invite code not found",
            ));
        }
        Ok(())
    }

    pub fn join_team(
        &self,
        human: &AuthenticatedHuman,
        input: &JoinTeamInput,
    ) -> Result<CloudTeam, ServerError> {
        let code_upper = input.code.trim().to_ascii_uppercase();
        if code_upper.is_empty() {
            return Err(ServerError::bad_request(
                "team.invite_not_found",
                "Invite code is required",
            ));
        }
        self.store
            .redeem_team_invite(&code_upper, &human.user_id, now_epoch())
    }

    pub fn list_members(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
    ) -> Result<Vec<CloudTeamMember>, ServerError> {
        let _role = self.require_team_role(team_id, &human.user_id)?;
        self.store.list_team_members(team_id, &human.user_id)
    }

    pub fn update_member_role(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
        target_user_id: &str,
        input: &UpdateTeamMemberRoleInput,
    ) -> Result<Vec<CloudTeamMember>, ServerError> {
        let my_role = self.require_team_role(team_id, &human.user_id)?;
        if my_role != "owner" {
            return Err(ServerError::forbidden(
                "team.owner_required",
                "Only the team owner can change member roles",
            ));
        }
        let new_role = input.role.trim();
        if new_role != "admin" && new_role != "member" {
            return Err(ServerError::bad_request(
                "team.invalid_role",
                "Role must be either 'admin' or 'member'",
            ));
        }
        let target_uid = target_user_id.trim();
        if target_uid == human.user_id {
            return Err(ServerError::bad_request(
                "team.owner_cannot_leave",
                "Team owner role cannot be downgraded",
            ));
        }
        let Some(target_role) = self.store.get_team_membership_role(team_id, target_uid)? else {
            return Err(ServerError::not_found(
                "team.not_member",
                "Target user is not a member of this team",
            ));
        };
        if target_role == "owner" {
            return Err(ServerError::forbidden(
                "team.forbidden",
                "Cannot modify team owner role",
            ));
        }
        self.store
            .update_team_member_role(team_id, target_uid, new_role)?;
        self.store.list_team_members(team_id, &human.user_id)
    }

    pub fn remove_or_leave_member(
        &self,
        human: &AuthenticatedHuman,
        team_id: &str,
        target_user_id: &str,
    ) -> Result<(), ServerError> {
        let my_role = self.require_team_role(team_id, &human.user_id)?;
        let target_uid = target_user_id.trim();

        if target_uid == human.user_id {
            if my_role == "owner" {
                return Err(ServerError::bad_request(
                    "team.owner_cannot_leave",
                    "Team owner must dissolve the team instead of leaving",
                ));
            }
            self.store.remove_team_member(team_id, target_uid)?;
            return Ok(());
        }

        let Some(target_role) = self.store.get_team_membership_role(team_id, target_uid)? else {
            return Err(ServerError::not_found(
                "team.not_member",
                "Target user is not a member of this team",
            ));
        };
        let allowed = match (my_role.as_str(), target_role.as_str()) {
            ("owner", "admin" | "member") => true,
            ("admin", "member") => true,
            _ => false,
        };
        if !allowed {
            return Err(ServerError::forbidden(
                "team.forbidden",
                "Insufficient permission to remove this member",
            ));
        }
        self.store.remove_team_member(team_id, target_uid)?;
        Ok(())
    }

    fn require_team_role(&self, team_id: &str, user_id: &str) -> Result<String, ServerError> {
        let clean_id = team_id.trim();
        if let Some(role) = self.store.get_team_membership_role(clean_id, user_id)? {
            return Ok(role);
        }
        if !self.store.team_exists(clean_id)? {
            return Err(ServerError::not_found("team.not_found", "Team not found"));
        }
        Err(ServerError::forbidden(
            "team.not_member",
            "You are not a member of this team",
        ))
    }
}
