use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

use crate::application::memory::journal_service::StageGenerationOutcome;
use crate::application::memory::{AdoptSkillDraftInput, ExplicitSkillSaveInput};
use crate::application::AppServices;
use crate::domain::agent::{CreateAgentInput, UpdateAgentInput};
use crate::domain::cloud_auth::{
    CreateInviteInput, CreateTeamInput, JoinTeamInput, RequestCloudOtpInput, UpdateProfileInput,
    UpdateTeamInput, UpdateTeamMemberRoleInput, VerifyCloudOtpInput,
};
use crate::domain::harness::HarnessImportInput;
use crate::domain::message::Attachment;
use crate::domain::milestone::{CreateMilestoneInput, UpdateMilestoneInput};
use crate::domain::project_doc::{CreateProjectDocInput, UpdateProjectDocInput};
use crate::domain::reference::MessageReference;
use crate::domain::room::{CreateRoomInput, UpdateRoomInput};
use crate::domain::room_doc::{CreateRoomDocInput, PromoteRoomDocInput, UpdateRoomDocInput};
use crate::domain::runtime_interaction::RuntimeInteractionResponse;
use crate::domain::settings::{ProviderUserConfig, UpdateSettingsInput};
use crate::domain::space::{CreateSpaceInput, UpdateSpaceInput};
use crate::domain::vault::{
    AdoptMemoryToSkillInput, CreateMemoryInput, CreateSkillInput, UpdateMemoryInput,
    UpdateSkillInput,
};
use crate::domain::work::{
    CreateWorkOrderInput, DeliverWorkOrderInput, QuickLaunchWorkOrderInput, ReworkWorkOrderInput,
    UpdateWorkOrderMetaInput,
};
use crate::domain::workspace::{CreateWorkspaceInput, UpdateWorkspaceInput};
use crate::infra::files::upload_store::{save_bytes_upload, save_path_upload};
use crate::infra::providers::catalog::get_provider_catalog_with_context;
use crate::infra::providers::registry::{is_valid_provider, list_providers_with_context};
use crate::infra::remote::auth::RemoteAuthManager;
use crate::infra::sqlite::legacy_migration::import_from_legacy_dir;
use crate::ipc::bootstrap::BootstrapPayload;
use crate::ipc::importer::HarnessListPayload;
use crate::ipc::local_runtime::ConfigureAdminInput;
use crate::ipc::run_blocking;
use crate::plugins::{
    GatewayInvokeRequest, ImportLocalMcpInput, IntentDiscoveryOptions, SetAgentDiscoveryScopeInput,
};
use crate::shared::error::{AppError, AppResult};
use crate::triggers::SaveScheduleRuleInput;
use crate::workflows::{
    StartWorkflowRunInput, SubmitWorkflowConfirmInput, WorkflowDefinition,
};

#[derive(Debug, serde::Deserialize)]
struct RemoteSendMessageInput {
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub references: Vec<MessageReference>,
    #[serde(default)]
    pub trigger_all: bool,
    #[serde(default)]
    pub client_msg_id: Option<String>,
}

/// Dispatch an authenticated `POST /api/rpc/:cmd` call onto `AppServices`, mirroring Tauri IPC
/// commands with both camelCase and snake_case parameter compatibility, `client_msg_id` idempotency,
/// and D91 per-client `X-One-Space-Id` isolation so concurrent remote devices never clobber one another.
pub async fn dispatch(
    services: &AppServices,
    auth: &Arc<RemoteAuthManager>,
    cmd: &str,
    args: Value,
    requested_space: Option<&str>,
    is_local_admin: bool,
) -> AppResult<Value> {
    let resolved_space = || -> String {
        opt_str(&args, "spaceId", "space_id")
            .or_else(|| requested_space.map(str::to_string))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| services.spaces.active_space_id())
    };
    match cmd {
        // Bootstrap & Providers
        "cmd_bootstrap" => {
            let sp = requested_space
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            to_val(run_bootstrap(services, sp.as_deref()).await?)
        }
        "cmd_list_providers" => to_val(run_list_providers(services).await?),
        "cmd_get_provider_models" => {
            let provider = req_str(&args, "provider", "provider")?;
            let refresh = opt_bool(&args, "refresh", "refresh").unwrap_or(false);
            to_val(run_get_provider_models(services, provider, refresh).await?)
        }
        "cmd_save_provider_config" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            let config: ProviderUserConfig = req_typed(&args, "config", "config")?;
            let svc = services.provider_setup.clone();
            to_val(run_blocking(move || svc.save_config(&provider_id, config)).await?)
        }
        "cmd_install_provider" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            to_val(services.provider_setup.start_install(&provider_id)?)
        }
        "cmd_uninstall_provider" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            to_val(services.provider_setup.start_uninstall(&provider_id)?)
        }
        "cmd_get_provider_install_state" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            let svc = services.provider_setup.clone();
            to_val(run_blocking(move || Ok(svc.get_install_state(&provider_id))).await?)
        }
        "cmd_launch_provider_login" | "cmd_open_provider_docs" => {
            Err(AppError::with_detail(
                "remote.local_only_command",
                "Host OS launcher commands must be executed on the local desktop client",
            ))
        }
        "cmd_test_provider" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            to_val(services.provider_setup.test_provider(&provider_id).await?)
        }

        // Spaces
        "cmd_list_spaces" => {
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.list()).await?)
        }
        "cmd_list_space_summaries" => {
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.list_summaries()).await?)
        }
        "cmd_create_space" => {
            let input: CreateSpaceInput = req_typed(&args, "input", "input")?;
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.create(&input)).await?)
        }
        "cmd_update_space" => {
            let space_id = req_str(&args, "spaceId", "space_id")?;
            let patch: UpdateSpaceInput = req_typed(&args, "patch", "patch")?;
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.update(&space_id, &patch)).await?)
        }
        // D91: Remote `cmd_switch_space` returns the requested space snapshot for THIS client
        // without mutating global `settings.active_space_id`, so other devices/windows stay isolated!
        "cmd_switch_space" => {
            let space_id = req_str(&args, "spaceId", "space_id")?;
            let svc = services.spaces.clone();
            to_val(
                run_blocking(move || {
                    if svc.list()?.iter().all(|s| s.id != space_id.trim()) {
                        return Err(AppError::not_found("space.not_found"));
                    }
                    svc.snapshot_for_space(&space_id)
                })
                .await?,
            )
        }
        "cmd_delete_space" => {
            let space_id = req_str(&args, "spaceId", "space_id")?;
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.delete(&space_id)).await?)
        }

        // Workspaces
        "cmd_list_workspaces" => {
            let space_id = resolved_space();
            let svc = services.workspaces.clone();
            to_val(run_blocking(move || svc.list_in_space(&space_id)).await?)
        }
        "cmd_create_workspace" => {
            let space_id = resolved_space();
            let input: CreateWorkspaceInput = req_typed(&args, "input", "input")?;
            let svc = services.workspaces.clone();
            to_val(run_blocking(move || svc.create_in_space(&space_id, &input)).await?)
        }
        "cmd_update_workspace" => {
            let workspace_id = req_str(&args, "workspaceId", "workspace_id")?;
            let patch: UpdateWorkspaceInput = req_typed(&args, "patch", "patch")?;
            let svc = services.workspaces.clone();
            to_val(run_blocking(move || svc.update(&workspace_id, &patch)).await?)
        }
        "cmd_delete_workspace" => {
            let workspace_id = req_str(&args, "workspaceId", "workspace_id")?;
            let svc = services.workspaces.clone();
            run_blocking(move || {
                svc.delete(&workspace_id)?;
                Ok(true)
            })
            .await
            .and_then(to_val)
        }

        // Project Space Documents
        "cmd_list_project_docs" => {
            let space_id = resolved_space();
            let workspace_id = opt_str(&args, "workspaceId", "workspace_id");
            let svc = services.project_docs.clone();
            to_val(
                run_blocking(move || {
                    match workspace_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(wid) => svc.list_by_workspace(wid),
                        None => svc.list_all_in_space(&space_id),
                    }
                })
                .await?,
            )
        }
        "cmd_create_project_doc" => {
            let space_id = resolved_space();
            let input: CreateProjectDocInput = req_typed(&args, "input", "input")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.create_in_space(&space_id, &input)).await?)
        }
        "cmd_create_project_doc_draft" => {
            let space_id = resolved_space();
            let input: CreateProjectDocInput = req_typed(&args, "input", "input")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.create_draft_in_space(&space_id, &input)).await?)
        }
        "cmd_update_project_doc" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let patch: UpdateProjectDocInput = req_typed(&args, "patch", "patch")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.update(doc_id, &patch)).await?)
        }
        "cmd_save_project_doc_draft" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let patch: UpdateProjectDocInput = req_typed(&args, "patch", "patch")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.save_draft(doc_id, &patch)).await?)
        }
        "cmd_publish_project_doc" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let patch: UpdateProjectDocInput = req_typed(&args, "patch", "patch")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.publish(doc_id, &patch)).await?)
        }
        "cmd_discard_project_doc_draft" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.discard_draft(doc_id)).await?)
        }
        "cmd_delete_project_doc" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.delete(doc_id)).await?)
        }
        "cmd_list_project_doc_revisions" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.list_revisions(doc_id)).await?)
        }
        "cmd_diff_project_doc_revisions" => {
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let from_version = req_i64(&args, "fromVersion", "from_version")?;
            let to_version = req_i64(&args, "toVersion", "to_version")?;
            let svc = services.project_docs.clone();
            to_val(
                run_blocking(move || svc.diff_revisions(doc_id, from_version, to_version)).await?,
            )
        }
        "cmd_list_project_doc_proposals" => {
            let space_id = resolved_space();
            let doc_id = opt_i64(&args, "docId", "doc_id");
            let status = opt_str(&args, "status", "status");
            let svc = services.project_docs.clone();
            to_val(
                run_blocking(move || {
                    svc.list_proposals_in_space(&space_id, doc_id, status.as_deref())
                })
                .await?,
            )
        }
        "cmd_diff_project_doc_proposal" => {
            let proposal_id = req_i64(&args, "proposalId", "proposal_id")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.diff_proposal(proposal_id)).await?)
        }
        "cmd_accept_project_doc_proposal" => {
            let proposal_id = req_i64(&args, "proposalId", "proposal_id")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.accept_proposal(proposal_id)).await?)
        }
        "cmd_reject_project_doc_proposal" => {
            let proposal_id = req_i64(&args, "proposalId", "proposal_id")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.reject_proposal(proposal_id)).await?)
        }

        // Room Docs
        "cmd_list_room_docs" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let svc = services.room_docs.clone();
            to_val(run_blocking(move || svc.list_by_room(&room_id)).await?)
        }
        "cmd_create_room_doc" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let input: CreateRoomDocInput = req_typed(&args, "input", "input")?;
            let svc = services.room_docs.clone();
            to_val(run_blocking(move || svc.create(&room_id, &input)).await?)
        }
        "cmd_update_room_doc" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let patch: UpdateRoomDocInput = req_typed(&args, "patch", "patch")?;
            let svc = services.room_docs.clone();
            to_val(run_blocking(move || svc.update(&room_id, doc_id, &patch)).await?)
        }
        "cmd_delete_room_doc" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let svc = services.room_docs.clone();
            to_val(run_blocking(move || svc.delete(&room_id, doc_id)).await?)
        }
        "cmd_promote_room_doc" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let input: PromoteRoomDocInput = req_typed(&args, "input", "input")?;
            let svc = services.room_docs.clone();
            to_val(
                run_blocking(move || svc.promote_to_project_space(&room_id, doc_id, &input))
                    .await?,
            )
        }
        "cmd_list_room_doc_revisions" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let svc = services.room_docs.clone();
            to_val(run_blocking(move || svc.list_revisions(&room_id, doc_id)).await?)
        }
        "cmd_diff_room_doc_revisions" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let doc_id = req_i64(&args, "docId", "doc_id")?;
            let from_version = req_i64(&args, "fromVersion", "from_version")?;
            let to_version = req_i64(&args, "toVersion", "to_version")?;
            let svc = services.room_docs.clone();
            to_val(
                run_blocking(move || {
                    svc.diff_revisions(&room_id, doc_id, from_version, to_version)
                })
                .await?,
            )
        }

        // Agents
        "cmd_list_agents" => {
            let svc = services.agents.clone();
            to_val(run_blocking(move || svc.list()).await?)
        }
        "cmd_create_agent" => {
            let input: CreateAgentInput = req_typed(&args, "input", "input")?;
            let svc = services.clone();
            to_val(
                run_blocking(move || {
                    let agent = svc.agents.create(&input)?;
                    svc.local_runtime
                        .warmup_if_managed(&agent.provider, &agent.model);
                    Ok(agent)
                })
                .await?,
            )
        }
        "cmd_update_agent" => {
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let patch: UpdateAgentInput = req_typed(&args, "patch", "patch")?;
            let svc = services.clone();
            let clear_grants = patch.sandbox_mode.is_some() || patch.provider.is_some();
            to_val(
                run_blocking(move || {
                    let agent = svc.agents.update(&agent_id, &patch)?;
                    if clear_grants {
                        svc.interactions.clear_agent_grants(&agent_id);
                    }
                    svc.local_runtime
                        .warmup_if_managed(&agent.provider, &agent.model);
                    Ok(agent)
                })
                .await?,
            )
        }
        "cmd_delete_agent" => {
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.clone();
            to_val(
                run_blocking(move || {
                    svc.agents.delete(&agent_id)?;
                    svc.interactions.cancel_for_agent(&agent_id);
                    Ok(true)
                })
                .await?,
            )
        }
        "cmd_open_or_create_dm" => {
            let space_id = resolved_space();
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let workspace_id = opt_str(&args, "workspaceId", "workspace_id");
            let svc = services.agents.clone();
            to_val(
                run_blocking(move || {
                    svc.open_or_create_dm_in_space(
                        &space_id,
                        &agent_id,
                        workspace_id.as_deref().unwrap_or(""),
                    )
                })
                .await?,
            )
        }
        "cmd_list_order_ephemeral_agents" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let svc = services.agents.clone();
            to_val(run_blocking(move || svc.list_ephemeral_by_order(&order_id)).await?)
        }
        "cmd_promote_ephemeral_agent" => {
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let name = opt_str(&args, "name", "name");
            let svc = services.agents.clone();
            to_val(
                run_blocking(move || svc.promote_ephemeral(&agent_id, name.as_deref())).await?,
            )
        }
        "cmd_list_agent_templates" => {
            let locale = opt_str(&args, "locale", "locale");
            let settings_svc = services.settings.clone();
            to_val(
                run_blocking(move || {
                    let code = match locale.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(c) => c.to_string(),
                        None => settings_svc
                            .get()
                            .map(|s| s.locale)
                            .unwrap_or_else(|_| "zh-CN".to_string()),
                    };
                    Ok(
                        crate::domain::agent_templates::list_agent_templates(
                            crate::domain::orchestration::prompt_templates::PromptLocale::from_code(&code),
                        )
                        .to_vec(),
                    )
                })
                .await?,
            )
        }

        // Rooms
        "cmd_list_rooms" => {
            let space_id = resolved_space();
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.list_in_space(&space_id)).await?)
        }
        "cmd_get_room" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.get(&room_id)).await?)
        }
        "cmd_open_or_create_self_memo" => {
            let space_id = resolved_space();
            let svc = services.rooms.clone();
            to_val(
                run_blocking(move || svc.open_or_create_self_memo_in_space(&space_id)).await?,
            )
        }
        "cmd_create_room" => {
            let space_id = resolved_space();
            let input: CreateRoomInput = req_typed(&args, "input", "input")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.create_in_space(&space_id, &input)).await?)
        }
        "cmd_update_room" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let patch: UpdateRoomInput = req_typed(&args, "patch", "patch")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.update(&room_id, &patch)).await?)
        }
        "cmd_delete_room" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let svc = services.clone();
            to_val(
                run_blocking(move || {
                    svc.orchestrator.abort_room_tasks_silently(&room_id);
                    svc.rooms.delete(&room_id)?;
                    Ok(true)
                })
                .await?,
            )
        }
        "cmd_dissolve_room" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let svc = services.clone();
            to_val(
                run_blocking(move || {
                    let mut cancelled_chat = svc.orchestrator.abort_room_tasks_silently(&room_id);
                    let child_huddles = svc.rooms.list_child_huddles(&room_id).unwrap_or_default();
                    for child in &child_huddles {
                        if !child.is_dissolved() {
                            cancelled_chat += svc.orchestrator.abort_room_tasks_silently(&child.id);
                        }
                    }
                    let cancelled_work = svc.work.cancel_undelivered_orders_for_room(&room_id);
                    svc.rooms.dissolve(
                        &room_id,
                        Some(&svc.paths.runtime_dir),
                        cancelled_chat + cancelled_work,
                    )
                })
                .await?,
            )
        }
        "cmd_mark_room_read" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let up_to = opt_i64(&args, "upToMsgId", "up_to_msg_id").unwrap_or(0);
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.mark_read(&room_id, up_to)).await?)
        }
        "cmd_add_room_member" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.add_member(&room_id, &agent_id)).await?)
        }
        "cmd_remove_room_member" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.clone();
            to_val(
                run_blocking(move || {
                    let room = svc.rooms.remove_member(&room_id, &agent_id)?;
                    svc.interactions.clear_room_agent_grants(&room_id, &agent_id);
                    Ok(room)
                })
                .await?,
            )
        }
        "cmd_set_member_nickname" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let nickname = req_str(&args, "nickname", "nickname")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.set_member_nickname(&room_id, &agent_id, &nickname)).await?)
        }
        "cmd_set_room_role_lead" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.set_role_lead(&room_id, &agent_id)).await?)
        }
        "cmd_conclude_role_huddle" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            to_val(
                services
                    .orchestrator
                    .conclude_role_huddle(&room_id, None, true)
                    .await?,
            )
        }
        "cmd_open_peer_review_huddle" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let msg_id = req_i64(&args, "msgId", "msg_id")?;
            let orch = services.orchestrator.clone();
            to_val(run_blocking(move || orch.start_peer_review_huddle(&room_id, msg_id)).await?)
        }
        "cmd_reset_member_session" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.clone();
            to_val(
                run_blocking(move || {
                    let room = svc.rooms.reset_member_session(&room_id, &agent_id)?;
                    svc.interactions.clear_room_agent_grants(&room_id, &agent_id);
                    Ok(room)
                })
                .await?,
            )
        }
        "cmd_stop_room" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let orch = services.orchestrator.clone();
            to_val(run_blocking(move || orch.stop_room(&room_id)).await?)
        }
        "cmd_trigger_member" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let orch = services.orchestrator.clone();
            to_val(
                run_blocking(move || {
                    orch.trigger_member(&room_id, &agent_id)?;
                    Ok(true)
                })
                .await?,
            )
        }
        "cmd_retry_failed_message" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let msg_id = req_i64(&args, "msgId", "msg_id")?;
            let orch = services.orchestrator.clone();
            to_val(
                run_blocking(move || {
                    orch.retry_failed_message(&room_id, msg_id)?;
                    Ok(true)
                })
                .await?,
            )
        }

        // Room Memory, Milestones & Journals
        "cmd_list_room_milestones" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let svc = services.milestones.clone();
            to_val(run_blocking(move || svc.list_milestones(&room_id)).await?)
        }
        "cmd_create_room_milestone" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let input: CreateMilestoneInput = req_typed(&args, "input", "input")?;
            let svc = services.milestones.clone();
            to_val(run_blocking(move || svc.create_milestone(&room_id, &input)).await?)
        }
        "cmd_update_room_milestone" => {
            let milestone_id = req_str(&args, "milestoneId", "milestone_id")?;
            let input: UpdateMilestoneInput = req_typed(&args, "input", "input")?;
            let svc = services.milestones.clone();
            to_val(run_blocking(move || svc.update_milestone(&milestone_id, &input)).await?)
        }
        "cmd_delete_room_milestone" => {
            let milestone_id = req_str(&args, "milestoneId", "milestone_id")?;
            let svc = services.milestones.clone();
            to_val(run_blocking(move || svc.delete_milestone(&milestone_id)).await?)
        }
        "cmd_list_room_journals" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = opt_str(&args, "agentId", "agent_id");
            let kind = opt_str(&args, "kind", "kind");
            let svc = services.journals.clone();
            to_val(
                run_blocking(move || {
                    svc.list_journals(&room_id, agent_id.as_deref(), kind.as_deref(), 60)
                })
                .await?,
            )
        }
        "cmd_generate_member_stage_report" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.journals.clone();
            let journal = match svc
                .generate_stage_report(&room_id, &agent_id, true, None)
                .await?
            {
                StageGenerationOutcome::Created { journal, .. }
                | StageGenerationOutcome::ExtendedExisting(journal) => journal,
                StageGenerationOutcome::SkippedMinActivity => {
                    return Err(AppError::invalid("journal.nothing_to_summarize"));
                }
                StageGenerationOutcome::CancelledForForeground => {
                    return Err(AppError::invalid("journal.cancelled_for_foreground"));
                }
            };
            to_val(journal)
        }
        "cmd_generate_room_weekly_rollup" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = opt_str(&args, "agentId", "agent_id");
            to_val(
                services
                    .journals
                    .generate_weekly_rollup(&room_id, agent_id.as_deref())
                    .await?,
            )
        }
        "cmd_delete_room_journal" => {
            let journal_id = req_str(&args, "journalId", "journal_id")?;
            let svc = services.journals.clone();
            to_val(run_blocking(move || svc.delete_journal(&journal_id)).await?)
        }
        "cmd_update_room_journal_docs" => {
            let journal_id = req_str(&args, "journalId", "journal_id")?;
            let room_doc_ids: Vec<i64> = req_typed(&args, "roomDocIds", "room_doc_ids")?;
            let svc = services.journals.clone();
            to_val(run_blocking(move || svc.update_journal_room_docs(&journal_id, &room_doc_ids)).await?)
        }
        "cmd_rollover_member_session_with_memory" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.journals.clone();
            let interactions = services.interactions.clone();
            to_val(
                run_blocking(move || {
                    let room = svc.rollover_member_session(&room_id, &agent_id)?;
                    interactions.clear_room_agent_grants(&room_id, &agent_id);
                    Ok(room)
                })
                .await?,
            )
        }
        "cmd_resolve_goal_shift" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let prompt_msg_id = req_i64(&args, "promptMsgId", "prompt_msg_id")?;
            let action = req_str(&args, "action", "action")?;
            let orch = services.orchestrator.clone();
            to_val(
                run_blocking(move || orch.resolve_goal_shift(&room_id, prompt_msg_id, &action))
                    .await?,
            )
        }

        // Messages & Topics (with client_msg_id idempotency on send)
        "cmd_list_messages" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let after_id = opt_i64(&args, "afterId", "after_id").unwrap_or(0);
            let limit = opt_i64(&args, "limit", "limit").unwrap_or(200);
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.list_messages(&room_id, after_id, limit)).await?)
        }
        "cmd_send_message" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let input: RemoteSendMessageInput = req_typed(&args, "input", "input")?;
            let svc = services.clone();
            let auth_clone = auth.clone();
            to_val(
                run_blocking(move || {
                    if let Some(ref cid) = input.client_msg_id {
                        if let Some((prev_room, prev_id)) = auth_clone.lookup_idempotent_message(cid)? {
                            if prev_room == room_id {
                                let found = svc.rooms.list_messages(&room_id, prev_id - 1, 1)?;
                                if let Some(msg) = found.into_iter().find(|m| m.id == prev_id) {
                                    return Ok(msg);
                                }
                            }
                        }
                    }
                    let msg = svc.orchestrator.send_user_message(
                        &room_id,
                        &input.content,
                        input.attachments,
                        input.references,
                        input.trigger_all,
                    )?;
                    if let Some(ref cid) = input.client_msg_id {
                        let _ = auth_clone.record_idempotent_message(cid, &room_id, msg.id);
                    }
                    Ok(msg)
                })
                .await?,
            )
        }
        "cmd_list_room_topics" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let limit = opt_i64(&args, "limit", "limit").unwrap_or(24).max(1) as usize;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.list_topics(&room_id, limit)).await?)
        }
        "cmd_get_topic_messages" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let topic_id = req_i64(&args, "topicId", "topic_id")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.get_topic_messages(&room_id, topic_id)).await?)
        }

        // Vault (Memories & Skills)
        "cmd_list_memories" => {
            let space_id = resolved_space();
            let scope = opt_str(&args, "scope", "scope");
            let agent_id = opt_str(&args, "agentId", "agent_id");
            let svc = services.vault.clone();
            to_val(
                run_blocking(move || {
                    svc.list_memories_in_space(&space_id, scope.as_deref(), agent_id.as_deref())
                })
                .await?,
            )
        }
        "cmd_create_memory" => {
            let space_id = resolved_space();
            let input: CreateMemoryInput = req_typed(&args, "input", "input")?;
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.create_memory_in_space(&space_id, &input)).await?)
        }
        "cmd_update_memory" => {
            let mem_id = req_str(&args, "memId", "mem_id")?;
            let patch: UpdateMemoryInput = req_typed(&args, "patch", "patch")?;
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.update_memory(&mem_id, &patch)).await?)
        }
        "cmd_review_memory" => {
            let mem_id = req_str(&args, "memId", "mem_id")?;
            let action = req_str(&args, "action", "action")?;
            let root_ws = opt_str(&args, "rootWorkspaceId", "root_workspace_id");
            let svc = services.vault.clone();
            to_val(
                run_blocking(move || svc.review_memory(&mem_id, &action, root_ws.as_deref()))
                    .await?,
            )
        }
        "cmd_adopt_memory_to_skill" => {
            let input: AdoptMemoryToSkillInput = req_typed(&args, "input", "input")?;
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.adopt_memory_to_skill(&input)).await?)
        }
        "cmd_delete_memory" => {
            let mem_id = req_str(&args, "memId", "mem_id")?;
            let svc = services.vault.clone();
            to_val(
                run_blocking(move || {
                    svc.delete_memory(&mem_id)?;
                    Ok(true)
                })
                .await?,
            )
        }
        "cmd_list_skills" => {
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.list_skills()).await?)
        }
        "cmd_create_skill" => {
            let input: CreateSkillInput = req_typed(&args, "input", "input")?;
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.create_skill(&input)).await?)
        }
        "cmd_update_skill" => {
            let skill_id = req_str(&args, "skillId", "skill_id")?;
            let patch: UpdateSkillInput = req_typed(&args, "patch", "patch")?;
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.update_skill(&skill_id, &patch)).await?)
        }
        "cmd_delete_skill" => {
            let skill_id = req_str(&args, "skillId", "skill_id")?;
            let svc = services.vault.clone();
            to_val(
                run_blocking(move || {
                    svc.delete_skill(&skill_id)?;
                    Ok(true)
                })
                .await?,
            )
        }
        "cmd_list_skill_evolution_drafts" => {
            let space_id = opt_str(&args, "spaceId", "space_id").or_else(|| requested_space.map(str::to_string));
            let status = opt_str(&args, "status", "status");
            let svc = services.skill_evolution.clone();
            to_val(
                run_blocking(move || svc.list_drafts(space_id.as_deref(), status.as_deref()))
                    .await?,
            )
        }
        "cmd_preview_skill_evolution_draft" => {
            let draft_id = req_str(&args, "draftId", "draft_id")?;
            let svc = services.skill_evolution.clone();
            to_val(run_blocking(move || svc.preview_draft(&draft_id)).await?)
        }
        "cmd_adopt_skill_evolution_draft" => {
            let input: AdoptSkillDraftInput = req_typed(&args, "input", "input")?;
            let svc = services.skill_evolution.clone();
            to_val(run_blocking(move || svc.adopt_draft(&input)).await?)
        }
        "cmd_dismiss_skill_evolution_draft" => {
            let draft_id = req_str(&args, "draftId", "draft_id")?;
            let svc = services.skill_evolution.clone();
            to_val(run_blocking(move || svc.dismiss_draft(&draft_id)).await?)
        }
        "cmd_save_explicit_skill_method" => {
            let input: ExplicitSkillSaveInput = req_typed(&args, "input", "input")?;
            let svc = services.skill_evolution.clone();
            to_val(run_blocking(move || svc.save_explicit_skill_method(&input)).await?)
        }

        // Settings, Maintenance & Local Runtime
        "cmd_get_settings" => {
            let svc = services.settings.clone();
            to_val(run_blocking(move || svc.get()).await?)
        }
        "cmd_update_settings" => {
            let patch: UpdateSettingsInput = req_typed(&args, "patch", "patch")?;
            let svc = services.settings.clone();
            to_val(run_blocking(move || svc.update(&patch)).await?)
        }
        "cmd_apply_admin_to_all" => {
            let svc = services.settings.clone();
            to_val(run_blocking(move || svc.apply_admin_to_all()).await?)
        }
        "cmd_set_default_user_nickname" => {
            let nickname = req_str(&args, "nickname", "nickname")?;
            let svc = services.settings.clone();
            to_val(run_blocking(move || svc.set_default_user_nickname(&nickname)).await?)
        }
        "cmd_import_legacy_data" => {
            if !is_local_admin {
                return Err(AppError::with_detail(
                    "remote.local_only_command",
                    "Legacy local data import is restricted to the local desktop client",
                ));
            }
            let source_dir = req_str(&args, "sourceDir", "source_dir")?;
            let paths = services.paths.clone();
            to_val(
                run_blocking(move || import_from_legacy_dir(&PathBuf::from(source_dir.trim()), &paths))
                    .await?,
            )
        }
        "cmd_get_storage_report" => {
            let svc = services.maintenance.clone();
            to_val(run_blocking(move || svc.scan_storage()).await?)
        }
        "cmd_run_cleanup" => to_val(services.maintenance.start_cleanup("manual")?),
        "cmd_get_maintenance_state" => {
            let svc = services.maintenance.clone();
            to_val(run_blocking(move || Ok(svc.get_state())).await?)
        }
        "cmd_get_local_runtime_status" => to_val(services.local_runtime.status().await?),
        "cmd_test_ollama" => {
            let base_url = opt_str(&args, "baseUrl", "base_url");
            to_val(services.local_runtime.test_ollama(base_url.as_deref()).await?)
        }
        "cmd_start_builtin_setup" => {
            let model_id = opt_str(&args, "modelId", "model_id");
            let bind_admin = opt_bool(&args, "bindAdmin", "bind_admin").unwrap_or(true);
            to_val(
                services
                    .local_runtime
                    .start_builtin_setup(model_id.as_deref().unwrap_or("qwen2.5-1.5b"), bind_admin)?,
            )
        }
        "cmd_start_ollama_pull" => {
            let model_name = req_str(&args, "modelName", "model_name")?;
            let bind_admin = opt_bool(&args, "bindAdmin", "bind_admin").unwrap_or(false);
            to_val(services.local_runtime.start_ollama_pull(&model_name, bind_admin)?)
        }
        "cmd_cancel_local_download" => to_val(services.local_runtime.cancel_download()?),
        "cmd_delete_managed_model" => {
            let model_id = req_str(&args, "modelId", "model_id")?;
            to_val(services.local_runtime.delete_managed_model(&model_id).await?)
        }
        "cmd_configure_admin" => {
            let input: ConfigureAdminInput = req_typed(&args, "input", "input")?;
            let svc = services.local_runtime.clone();
            to_val(
                run_blocking(move || {
                    svc.configure_admin(&input.provider, &input.model, &input.effort, input.mark_onboarded)
                })
                .await?,
            )
        }
        "cmd_complete_admin_onboarding" => {
            let svc = services.local_runtime.clone();
            to_val(run_blocking(move || svc.mark_onboarding_completed()).await?)
        }

        // Importer
        "cmd_list_harness_sessions" => {
            let source = opt_str(&args, "source", "source").unwrap_or_else(|| "all".to_string());
            let query = opt_str(&args, "query", "query").unwrap_or_default();
            let limit = opt_i64(&args, "limit", "limit").unwrap_or(80).max(1) as usize;
            let svc = services.importer.clone();
            to_val(
                run_blocking(move || {
                    let (items, sources) = svc.list(&source, &query, limit)?;
                    Ok(HarnessListPayload { items, sources })
                })
                .await?,
            )
        }
        "cmd_preview_harness_session" => {
            let source = req_str(&args, "source", "source")?;
            let session_id = req_str(&args, "sessionId", "session_id")?;
            let limit = opt_i64(&args, "limit", "limit").unwrap_or(14).max(1) as usize;
            let svc = services.importer.clone();
            to_val(run_blocking(move || svc.preview(&source, &session_id, limit)).await?)
        }
        "cmd_import_harness_session" => {
            let input: HarnessImportInput = req_typed(&args, "input", "input")?;
            let svc = services.importer.clone();
            to_val(run_blocking(move || svc.import_clone(&input)).await?)
        }

        // Files & Uploads
        "cmd_upload_file_bytes" => {
            let name = req_str(&args, "name", "name")?;
            let base64_data = req_str(&args, "base64Data", "base64_data")?;
            let mime = opt_str(&args, "mime", "mime");
            let dir = services.paths.uploads_dir.clone();
            to_val(
                run_blocking(move || save_bytes_upload(&dir, &name, &base64_data, mime.as_deref()))
                    .await?,
            )
        }
        "cmd_upload_file_path" => {
            if !is_local_admin {
                return Err(AppError::with_detail(
                    "remote.local_only_command",
                    "Host local filesystem path upload is restricted to the local desktop client; upload bytes via cmd_upload_file_bytes instead",
                ));
            }
            let source_path = req_str(&args, "sourcePath", "source_path")?;
            let dir = services.paths.uploads_dir.clone();
            to_val(
                run_blocking(move || save_path_upload(&dir, &PathBuf::from(source_path.trim())))
                    .await?,
            )
        }
        "cmd_read_local_file_preview" | "cmd_open_link" => {
            Err(AppError::with_detail(
                "remote.local_only_command",
                "Host local filesystem and launcher commands are not exposed over remote RPC; upload bytes via cmd_upload_file_bytes instead",
            ))
        }

        // Workbench / Work Orders
        "cmd_list_work_orders" => {
            let space_id = resolved_space();
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.list_orders_in_space(&space_id)).await?)
        }
        "cmd_get_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.get_order(&order_id)).await?)
        }
        "cmd_create_work_order" => {
            let space_id = resolved_space();
            let input: CreateWorkOrderInput = req_typed(&args, "input", "input")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.create_order_in_space(&space_id, &input)).await?)
        }
        "cmd_update_work_order_meta" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let patch: UpdateWorkOrderMetaInput = req_typed(&args, "patch", "patch")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.update_order_meta(&order_id, &patch)).await?)
        }
        "cmd_preview_work_roster" => {
            let workspace_id = opt_str(&args, "workspaceId", "workspace_id").unwrap_or_default();
            let squad_agent_ids: Option<Vec<String>> =
                opt_typed(&args, "squadAgentIds", "squad_agent_ids")?;
            let svc = services.work.clone();
            to_val(
                run_blocking(move || {
                    svc.preview_work_roster(&workspace_id, squad_agent_ids.as_deref())
                })
                .await?,
            )
        }
        "cmd_plan_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            to_val(services.work.plan_order_now(&order_id).await?)
        }
        "cmd_ask_work_order_agent" => {
            let input: crate::domain::work::AskWorkOrderAgentInput =
                req_typed(&args, "input", "input")?;
            to_val(services.work.ask_order_agent(&input).await?)
        }
        "cmd_quick_launch_work_order" => {
            let input: QuickLaunchWorkOrderInput = req_typed(&args, "input", "input")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.quick_launch_from_room(&input, &[])).await?)
        }
        "cmd_approve_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.approve_or_resume(&order_id)).await?)
        }
        "cmd_retry_work_order_with_mode" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let mode = req_str(&args, "mode", "mode")?;
            let target_subdir = opt_str(&args, "targetSubdir", "target_subdir");
            let svc = services.work.clone();
            to_val(
                run_blocking(move || {
                    svc.retry_order_with_mode(&order_id, &mode, target_subdir.as_deref())
                })
                .await?,
            )
        }
        "cmd_rework_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let input: ReworkWorkOrderInput = req_typed(&args, "input", "input")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.request_rework(&order_id, &input)).await?)
        }
        "cmd_append_work_review_stage" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let agent_ids: Vec<String> = req_typed(&args, "agentIds", "agent_ids")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.assign_review_agents(&order_id, &agent_ids)).await?)
        }
        "cmd_read_work_artifact_preview" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let unit_id = req_str(&args, "unitId", "unit_id")?;
            let relative_path = req_str(&args, "relativePath", "relative_path")?;
            let checkpoint_id = opt_str(&args, "checkpointId", "checkpoint_id");
            let svc = services.work.clone();
            to_val(
                run_blocking(move || {
                    svc.read_artifact_preview(
                        &order_id,
                        &unit_id,
                        &relative_path,
                        checkpoint_id.as_deref(),
                    )
                })
                .await?,
            )
        }
        "cmd_list_checkpoint_artifacts" => {
            let checkpoint_id = req_str(&args, "checkpointId", "checkpoint_id")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.list_checkpoint_artifacts(&checkpoint_id)).await?)
        }
        "cmd_restore_work_checkpoint" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let unit_id = req_str(&args, "unitId", "unit_id")?;
            let checkpoint_id = req_str(&args, "checkpointId", "checkpoint_id")?;
            let svc = services.work.clone();
            to_val(
                run_blocking(move || svc.restore_checkpoint(&order_id, &unit_id, &checkpoint_id))
                    .await?,
            )
        }
        "cmd_deliver_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let input: DeliverWorkOrderInput = req_typed(&args, "input", "input")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.deliver_order(&order_id, &input)).await?)
        }
        "cmd_stop_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.stop_order(&order_id)).await?)
        }
        "cmd_cancel_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let cleanup = opt_bool(&args, "cleanupSandboxes", "cleanup_sandboxes").unwrap_or(true);
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.cancel_order(&order_id, cleanup)).await?)
        }
        "cmd_delete_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.delete_order(&order_id)).await?)
        }
        "cmd_open_work_externally" => Err(AppError::with_detail(
            "remote.local_only_command",
            "Opening local files/folders externally is restricted to the local desktop client",
        )),
        "cmd_get_work_snapshot" => {
            let sid = resolved_space();
            let query = services.work_query.clone();
            to_val(run_blocking(move || query.list_snapshot(&sid)).await?)
        }
        "cmd_pause_work_order_tree" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let mode = opt_str(&args, "mode", "mode");
            let sid = resolved_space();
            let db = services.db.clone();
            let engine = services.execution.clone();
            to_val(
                run_blocking(move || {
                    let pause_mode = if mode.as_deref() == Some("immediate") {
                        crate::execution::wire::PauseMode::Immediate
                    } else {
                        crate::execution::wire::PauseMode::Graceful
                    };
                    let now = crate::shared::time::now_epoch();
                    let pause_id = db.write_tx(|tx| {
                        crate::work::control::pause_order_tree_in_tx(
                            tx,
                            &sid,
                            &order_id,
                            "remote_owner",
                            pause_mode,
                            now,
                        )
                    })?;
                    if pause_mode == crate::execution::wire::PauseMode::Immediate {
                        if let Ok(Some((_, projected))) =
                            crate::work::query::WorkQueryService::new(db)
                                .get_order_snapshot(&sid, &order_id)
                        {
                            if let Some(run_id) = projected.execution.run_id {
                                engine.signal_cancel_for_run(&sid, &run_id);
                            }
                        }
                    }
                    Ok(pause_id)
                })
                .await?,
            )
        }
        "cmd_resume_work_order_pause" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let pause_id = req_str(&args, "pauseId", "pause_id")?;
            let sid = resolved_space();
            let db = services.db.clone();
            let engine = services.execution.clone();
            to_val(
                run_blocking(move || {
                    let now = crate::shared::time::now_epoch();
                    let boot = engine.boot_instance().to_string();
                    let registered = engine.registered_kinds();
                    db.write_tx(|tx| {
                        crate::work::control::resume_order_pause_in_tx(
                            tx,
                            &sid,
                            &order_id,
                            &pause_id,
                            now,
                            &boot,
                            &registered,
                        )
                    })
                })
                .await?,
            )
        }
        "cmd_answer_execution_wait" => {
            let run_id = req_str(&args, "runId", "run_id")?;
            let wait_id = req_str(&args, "waitId", "wait_id")?;
            let action = req_str(&args, "action", "action")?;
            let sid = resolved_space();
            let feedback = opt_str(&args, "feedback", "feedback");
            let request_id = opt_str(&args, "requestId", "request_id");
            let engine = services.execution.clone();
            to_val(
                run_blocking(move || {
                    let req_id = request_id
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| crate::shared::id::uid("wans"));
                    engine.execute_command(crate::execution::ports::EngineCommand {
                        request_id: req_id.clone(),
                        space_id: sid,
                        actor_id: "remote_owner".to_string(),
                        run_id,
                        expected_revision: None,
                        action: crate::execution::ports::EngineAction::AnswerWait {
                            wait_id,
                            answer: crate::execution::wire::Answer {
                                v: crate::execution::wire::V1,
                                actor_id: "remote_owner".to_string(),
                                request_id: req_id,
                                action,
                                revision: 1,
                                materials: std::collections::BTreeMap::new(),
                                feedback,
                                decision_id: None,
                                material_set_id: None,
                            },
                        },
                    })
                })
                .await?,
            )
        }

        // Runtime Interactions (Approvals & Questions)
        "cmd_list_pending_interactions" => to_val(services.interactions.list_pending()),
        "cmd_respond_runtime_interaction" => {
            let request_id = req_str(&args, "requestId", "request_id")?;
            let response: RuntimeInteractionResponse = req_typed(&args, "response", "response")?;
            to_val(services.interactions.respond(&request_id, response)?)
        }

        // Desktop-only updater safe fallback
        "cmd_get_app_update_state" | "cmd_check_app_update" => Ok(json!({
            "status": "unconfigured",
            "current_version": env!("CARGO_PKG_VERSION"),
            "platform_target": "remote",
            "configured": false,
            "trigger": "",
            "latest_version": "",
            "release_notes": "",
            "published_at": 0,
            "downloaded_bytes": 0,
            "total_bytes": 0,
            "percent": 0,
            "last_checked_at": 0,
            "error_code": "",
            "error_detail": ""
        })),

        "cmd_get_cloud_auth_state" => to_val(services.cloud_auth.get_state()),
        "cmd_probe_team_server" => {
            let server_url = req_str(&args, "serverUrl", "server_url")?;
            to_val(services.cloud_auth.probe_server(&server_url).await?)
        }
        "cmd_request_cloud_otp" => {
            let input: RequestCloudOtpInput = req_typed(&args, "input", "input")?;
            to_val(services.cloud_auth.request_otp(&input).await?)
        }
        "cmd_verify_cloud_otp" => {
            let input: VerifyCloudOtpInput = req_typed(&args, "input", "input")?;
            to_val(services.cloud_auth.verify_otp(&input).await?)
        }
        "cmd_refresh_cloud_session" => to_val(services.cloud_auth.refresh_session().await?),
        "cmd_update_cloud_profile" => {
            let input: UpdateProfileInput = req_typed(&args, "input", "input")?;
            to_val(services.cloud_auth.update_profile(&input).await?)
        }
        "cmd_list_cloud_sessions" => to_val(services.cloud_auth.list_sessions().await?),
        "cmd_revoke_cloud_session" => {
            let session_id = req_str(&args, "sessionId", "session_id")?;
            to_val(services.cloud_auth.revoke_session(&session_id).await?)
        }
        "cmd_cloud_logout" => to_val(services.cloud_auth.logout().await?),
        "cmd_cloud_get_team_snapshot" => to_val(services.cloud_teams.get_snapshot().await?),
        "cmd_cloud_create_team" => {
            let input: CreateTeamInput = req_typed(&args, "input", "input")?;
            to_val(services.cloud_teams.create_team(&input).await?)
        }
        "cmd_cloud_update_team" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            let input: UpdateTeamInput = req_typed(&args, "input", "input")?;
            to_val(services.cloud_teams.update_team(&team_id, &input).await?)
        }
        "cmd_cloud_delete_team" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            services.cloud_teams.delete_team(&team_id).await?;
            Ok(json!({ "ok": true }))
        }
        "cmd_cloud_list_team_invites" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            to_val(services.cloud_teams.list_invites(&team_id).await?)
        }
        "cmd_cloud_create_team_invite" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            let input: CreateInviteInput = opt_typed(&args, "input", "input")?.unwrap_or_default();
            to_val(services.cloud_teams.create_invite(&team_id, &input).await?)
        }
        "cmd_cloud_revoke_team_invite" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            let invite_id = req_str(&args, "inviteId", "invite_id")?;
            services.cloud_teams.revoke_invite(&team_id, &invite_id).await?;
            Ok(json!({ "ok": true }))
        }
        "cmd_cloud_join_team" => {
            let input: JoinTeamInput = req_typed(&args, "input", "input")?;
            to_val(services.cloud_teams.join_team(&input).await?)
        }
        "cmd_cloud_list_team_members" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            to_val(services.cloud_teams.list_members(&team_id).await?)
        }
        "cmd_cloud_update_team_member_role" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            let user_id = req_str(&args, "userId", "user_id")?;
            let input: UpdateTeamMemberRoleInput = req_typed(&args, "input", "input")?;
            to_val(
                services
                    .cloud_teams
                    .update_member_role(&team_id, &user_id, &input)
                    .await?,
            )
        }
        "cmd_cloud_remove_team_member" => {
            let team_id = req_str(&args, "teamId", "team_id")?;
            let user_id = req_str(&args, "userId", "user_id")?;
            services.cloud_teams.remove_member(&team_id, &user_id).await?;
            Ok(json!({ "ok": true }))
        }

        // P1 Plugins & Local MCP Catalog
        "cmd_list_plugins" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.list_plugins_for_space(space_id.as_deref())).await?)
        }
        "cmd_import_local_mcp_plugin" => {
            let input: ImportLocalMcpInput = req_typed(&args, "input", "input")?;
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.import_local_mcp_plugin(input)).await?)
        }
        "cmd_set_space_plugin_enabled" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let enabled = opt_bool(&args, "enabled", "enabled").unwrap_or(true);
            let config_json = opt_str(&args, "configJson", "config_json");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.set_space_plugin_enabled(
                        space_id.as_deref(),
                        &plugin_id,
                        enabled,
                        config_json.as_deref(),
                    )
                })
                .await?,
            )
        }
        "cmd_set_agent_plugin_grant" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let policy = req_str(&args, "policy", "policy")?;
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.set_agent_plugin_grant(space_id.as_deref(), &agent_id, &plugin_id, &policy)
                })
                .await?,
            )
        }
        "cmd_list_agent_plugin_grants" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let agent_id = opt_str(&args, "agentId", "agent_id");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.list_agent_plugin_grants(space_id.as_deref(), agent_id.as_deref())
                })
                .await?,
            )
        }
        "cmd_uninstall_plugin" => {
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.uninstall_plugin(&plugin_id)).await?)
        }
        "cmd_get_agent_discovery_scope" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || svc.get_agent_discovery_scope(space_id.as_deref(), &agent_id))
                    .await?,
            )
        }
        "cmd_set_agent_discovery_scope" => {
            let mut input: SetAgentDiscoveryScopeInput = req_typed(&args, "input", "input")?;
            if input.space_id.is_none() {
                input.space_id = requested_space.map(str::to_string);
            }
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.set_agent_discovery_scope(input)).await?)
        }
        "cmd_discover_capabilities_for_intent" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let intent = req_str(&args, "intent", "intent")?;
            let mut opts = IntentDiscoveryOptions::default();
            if let Some(k) = args
                .get("topK")
                .or_else(|| args.get("top_k"))
                .and_then(|v| v.as_u64())
            {
                opts.top_k = (k as usize).clamp(1, 50);
            }
            if let Some(allow) = opt_bool(&args, "allowLocalPredictor", "allow_local_predictor") {
                opts.allow_local_predictor = allow;
            }
            to_val(
                services
                    .plugins
                    .discover_for_intent(space_id.as_deref(), &agent_id, &intent, opts)
                    .await?,
            )
        }
        "cmd_list_plugin_runtime_status" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.list_runtime_status(space_id.as_deref())).await?)
        }
        "cmd_stop_plugin_runtime" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            to_val(
                services
                    .plugins
                    .stop_plugin_runtime(space_id.as_deref(), &plugin_id)
                    .await?,
            )
        }
        "cmd_invoke_plugin_gateway" => {
            let mut input: GatewayInvokeRequest = req_typed(&args, "input", "input")?;
            if input.space_id.is_none() {
                input.space_id = requested_space.map(str::to_string);
            }
            let sync_wait = input.sync_wait_ms.map(std::time::Duration::from_millis);
            to_val(
                services
                    .plugins
                    .invoke_via_gateway_async(
                        input.space_id.as_deref(),
                        &input.agent_id,
                        &input.capability_id,
                        input.arguments,
                        input.idempotency_key.as_deref(),
                        sync_wait,
                        None,
                    )
                    .await?,
            )
        }
        "cmd_get_plugin_operation" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let operation_id = req_str(&args, "operationId", "operation_id")?;
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || svc.get_plugin_operation(space_id.as_deref(), &operation_id))
                    .await?,
            )
        }
        "cmd_list_plugin_operations" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let status = opt_str(&args, "status", "status");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.list_plugin_operations(space_id.as_deref(), status.as_deref())
                })
                .await?,
            )
        }
        "cmd_cancel_plugin_operation" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let operation_id = req_str(&args, "operationId", "operation_id")?;
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.cancel_plugin_operation(space_id.as_deref(), &operation_id)
                })
                .await?,
            )
        }
        "cmd_reconcile_plugin_operation" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let operation_id = req_str(&args, "operationId", "operation_id")?;
            to_val(
                services
                    .plugins
                    .reconcile_plugin_operation(space_id.as_deref(), &operation_id)
                    .await?,
            )
        }
        "cmd_diagnose_plugin_connection" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            to_val(
                services
                    .plugins
                    .diagnose_plugin_connection(space_id.as_deref(), &plugin_id)
                    .await?,
            )
        }
        "cmd_reconnect_plugin" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            to_val(
                services
                    .plugins
                    .reconnect_plugin(space_id.as_deref(), &plugin_id)
                    .await?,
            )
        }
        "cmd_get_space_grant_revision" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.get_space_grant_revision(space_id.as_deref())).await?)
        }

        // P3/P4 Workflows & Local Cron Schedules
        "cmd_list_workflows" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.list_workflows(space_id.as_deref())).await?)
        }
        "cmd_save_workflow" => {
            let workflow: WorkflowDefinition = req_typed(&args, "workflow", "workflow")?;
            let expected_ver: Option<i64> = args
                .get("expectedDefinitionVersion")
                .or_else(|| args.get("expected_definition_version"))
                .and_then(|v| v.as_i64());
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.save_workflow_checked(workflow, expected_ver)).await?,
            )
        }
        "cmd_apply_workflow_nl_patch" => {
            let input: crate::workflows::ApplyWorkflowNlPatchInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(svc.apply_nl_patch(input).await?)
        }
        "cmd_publish_workflow" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let workflow_id = req_str(&args, "workflowId", "workflow_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.publish_workflow(space_id.as_deref(), &workflow_id))
                    .await?,
            )
        }
        "cmd_delete_workflow" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let workflow_id = req_str(&args, "workflowId", "workflow_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.delete_workflow(space_id.as_deref(), &workflow_id))
                    .await?,
            )
        }
        "cmd_preview_workflow_plan" => {
            let input: crate::workflows::PreviewWorkflowPlanInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || {
                    svc.preview_workflow_plan(
                        input.space_id.as_deref(),
                        &input.workflow_id,
                        input.partial.as_ref(),
                        input.initial_input.as_deref(),
                    )
                })
                .await?,
            )
        }
        "cmd_start_workflow_run" => {
            let input: StartWorkflowRunInput = req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.start_workflow_run(input, 0)).await?)
        }
        "cmd_list_workflow_runs" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.list_workflow_runs(space_id.as_deref())).await?)
        }
        "cmd_get_workflow_run" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.get_workflow_run(space_id.as_deref(), &run_id)).await?,
            )
        }
        "cmd_submit_workflow_confirm" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let payload: SubmitWorkflowConfirmInput = req_typed(&args, "payload", "payload")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || {
                    svc.submit_run_confirmation(space_id.as_deref(), &run_id, payload)
                })
                .await?,
            )
        }
        "cmd_resume_workflow_run" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.resume_interrupted_run(space_id.as_deref(), &run_id))
                    .await?,
            )
        }
        "cmd_cancel_workflow_run" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.cancel_workflow_run(space_id.as_deref(), &run_id)).await?,
            )
        }
        "cmd_analyze_workflow_bindings" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let workflow_id = req_str(&args, "workflowId", "workflow_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.analyze_workflow_bindings(space_id.as_deref(), &workflow_id))
                    .await?,
            )
        }
        "cmd_inspect_hybrid_recovery" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.inspect_hybrid_recovery(space_id.as_deref(), &run_id))
                    .await?,
            )
        }
        "cmd_list_workflow_run_artifacts" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.list_run_artifacts(space_id.as_deref(), &run_id)).await?,
            )
        }
        "cmd_get_workflow_recovery_budget" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let root_run_id = req_str(&args, "rootRunId", "root_run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || {
                    svc.get_recovery_budget_status(space_id.as_deref(), &root_run_id)
                })
                .await?,
            )
        }
        "cmd_grant_workflow_recovery_rounds" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let root_run_id = req_str(&args, "rootRunId", "root_run_id")?;
            let request_id = req_str(&args, "requestId", "request_id")?;
            let extra_rounds: u32 = req_typed(&args, "extraRounds", "extra_rounds")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || {
                    svc.grant_extra_recovery_rounds(
                        space_id.as_deref(),
                        &root_run_id,
                        &request_id,
                        extra_rounds,
                    )
                })
                .await?,
            )
        }
        "cmd_discard_workflow_run" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let run_id = req_str(&args, "runId", "run_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.discard_workflow_run(space_id.as_deref(), &run_id)).await?,
            )
        }
        "cmd_list_schedules" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let svc = services.triggers.clone();
            to_val(run_blocking(move || svc.list_schedules(space_id.as_deref())).await?)
        }
        "cmd_save_schedule" => {
            let input: SaveScheduleRuleInput = req_typed(&args, "input", "input")?;
            let svc = services.triggers.clone();
            to_val(run_blocking(move || svc.save_schedule(input)).await?)
        }
        "cmd_toggle_schedule" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let schedule_id = req_str(&args, "scheduleId", "schedule_id")?;
            let enabled = opt_bool(&args, "enabled", "enabled").unwrap_or(true);
            let svc = services.triggers.clone();
            to_val(
                run_blocking(move || {
                    svc.toggle_schedule(space_id.as_deref(), &schedule_id, enabled)
                })
                .await?,
            )
        }
        "cmd_delete_schedule" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let schedule_id = req_str(&args, "scheduleId", "schedule_id")?;
            let svc = services.triggers.clone();
            to_val(
                run_blocking(move || svc.delete_schedule(space_id.as_deref(), &schedule_id)).await?,
            )
        }
        "cmd_trigger_schedule_once" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let schedule_id = req_str(&args, "scheduleId", "schedule_id")?;
            let is_catch_up = opt_bool(&args, "isCatchUp", "is_catch_up").unwrap_or(false);
            let svc = services.triggers.clone();
            to_val(
                run_blocking(move || {
                    svc.trigger_once(space_id.as_deref(), &schedule_id, is_catch_up)
                })
                .await?,
            )
        }
        "cmd_list_schedule_triggers" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let schedule_id = req_str(&args, "scheduleId", "schedule_id")?;
            let svc = services.triggers.clone();
            to_val(
                run_blocking(move || svc.list_schedule_triggers(space_id.as_deref(), &schedule_id))
                    .await?,
            )
        }
        "cmd_list_schedule_notifications" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let schedule_id = opt_str(&args, "scheduleId", "schedule_id");
            let svc = services.triggers.clone();
            to_val(
                run_blocking(move || {
                    svc.list_schedule_notifications(space_id.as_deref(), schedule_id.as_deref())
                })
                .await?,
            )
        }
        "cmd_clone_workflow" => {
            let input: crate::workflows::CloneWorkflowInput = req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.clone_workflow(input)).await?)
        }
        "cmd_list_workflow_drafts" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let status = opt_str(&args, "status", "status");
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.list_workflow_drafts(space_id.as_deref(), status.as_deref()))
                    .await?,
            )
        }
        "cmd_extract_workflow_from_orders" => {
            let input: crate::workflows::ExtractWorkflowFromTasksInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.extract_workflow_draft_from_orders(input)).await?)
        }
        "cmd_adopt_workflow_draft" => {
            let input: crate::workflows::AdoptWorkflowDraftInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.adopt_workflow_draft(input)).await?)
        }
        "cmd_dismiss_workflow_draft" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let draft_id = req_str(&args, "draftId", "draft_id")?;
            let svc = services.workflows.clone();
            to_val(
                run_blocking(move || svc.dismiss_workflow_draft(space_id.as_deref(), &draft_id))
                    .await?,
            )
        }
        "cmd_list_event_sources" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let svc = services.events.clone();
            to_val(run_blocking(move || svc.list_event_sources(space_id.as_deref())).await?)
        }
        "cmd_save_event_source" => {
            let input: crate::triggers::SaveEventSourceInput = req_typed(&args, "input", "input")?;
            let svc = services.events.clone();
            to_val(run_blocking(move || svc.save_event_source(input)).await?)
        }
        "cmd_delete_event_source" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let source_id = req_str(&args, "sourceId", "source_id")?;
            let svc = services.events.clone();
            to_val(
                run_blocking(move || svc.delete_event_source(space_id.as_deref(), &source_id))
                    .await?,
            )
        }
        "cmd_list_event_rules" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let source_id = opt_str(&args, "sourceId", "source_id");
            let svc = services.events.clone();
            to_val(
                run_blocking(move || {
                    svc.list_event_rules(space_id.as_deref(), source_id.as_deref())
                })
                .await?,
            )
        }
        "cmd_save_event_rule" => {
            let input: crate::triggers::SaveEventRuleInput = req_typed(&args, "input", "input")?;
            let svc = services.events.clone();
            to_val(run_blocking(move || svc.save_event_rule(input)).await?)
        }
        "cmd_toggle_event_rule" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let rule_id = req_str(&args, "ruleId", "rule_id")?;
            let enabled = opt_bool(&args, "enabled", "enabled").unwrap_or(true);
            let svc = services.events.clone();
            to_val(
                run_blocking(move || svc.toggle_event_rule(space_id.as_deref(), &rule_id, enabled))
                    .await?,
            )
        }
        "cmd_delete_event_rule" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let rule_id = req_str(&args, "ruleId", "rule_id")?;
            let svc = services.events.clone();
            to_val(
                run_blocking(move || svc.delete_event_rule(space_id.as_deref(), &rule_id)).await?,
            )
        }
        "cmd_list_event_receipts" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let source_id = opt_str(&args, "sourceId", "source_id");
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let svc = services.events.clone();
            to_val(
                run_blocking(move || {
                    svc.list_event_receipts(space_id.as_deref(), source_id.as_deref(), limit)
                })
                .await?,
            )
        }
        "cmd_prepare_event_writeback" => {
            let input: crate::triggers::PrepareEventWritebackInput =
                req_typed(&args, "input", "input")?;
            let svc = services.events.clone();
            to_val(run_blocking(move || svc.prepare_event_writeback(input)).await?)
        }
        "cmd_revise_event_writeback" => {
            let input: crate::triggers::ReviseEventWritebackInput =
                req_typed(&args, "input", "input")?;
            let svc = services.events.clone();
            to_val(run_blocking(move || svc.revise_event_writeback(input)).await?)
        }
        "cmd_confirm_event_writeback" => {
            let input: crate::triggers::ConfirmEventWritebackInput =
                req_typed(&args, "input", "input")?;
            to_val(services.events.confirm_and_send_event_writeback(input).await?)
        }
        "cmd_list_event_writebacks" => {
            let space_id = opt_str(&args, "spaceId", "space_id");
            let receipt_id = opt_str(&args, "receiptId", "receipt_id");
            let svc = services.events.clone();
            to_val(
                run_blocking(move || {
                    svc.list_event_writebacks(space_id.as_deref(), receipt_id.as_deref())
                })
                .await?,
            )
        }
        "cmd_export_workflow_template_bundle" => {
            let input: crate::workflows::ExportWorkflowTemplateInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.export_template_bundle(input)).await?)
        }
        "cmd_preview_template_bundle_import" => {
            let input: crate::workflows::PreviewTemplateImportInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.preview_template_bundle_import(input)).await?)
        }
        "cmd_import_template_bundle" => {
            let input: crate::workflows::ImportTemplateBundleInput =
                req_typed(&args, "input", "input")?;
            let svc = services.workflows.clone();
            to_val(run_blocking(move || svc.import_template_bundle(input)).await?)
        }
        "cmd_resolve_plugin_install_plan" => {
            let root: crate::plugins::PackageCatalogEntry = req_typed(&args, "root", "root")?;
            let catalog: Vec<crate::plugins::PackageCatalogEntry> =
                opt_typed(&args, "catalog", "catalog")?.unwrap_or_default();
            let extras: Vec<crate::plugins::PackageCatalogEntry> =
                opt_typed(&args, "extraLocalPackages", "extra_local_packages")?.unwrap_or_default();
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || svc.resolve_plugin_install_plan(&root, &catalog, &extras))
                    .await?,
            )
        }
        "cmd_install_plugin_with_dependencies" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let root: crate::plugins::PackageCatalogEntry = req_typed(&args, "root", "root")?;
            let catalog: Vec<crate::plugins::PackageCatalogEntry> =
                opt_typed(&args, "catalog", "catalog")?.unwrap_or_default();
            let extras: Vec<crate::plugins::PackageCatalogEntry> =
                opt_typed(&args, "extraLocalPackages", "extra_local_packages")?.unwrap_or_default();
            let enable = opt_bool(&args, "enableInSpace", "enable_in_space").unwrap_or(true);
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.install_plugin_with_dependencies(
                        space_id.as_deref(),
                        &root,
                        &catalog,
                        &extras,
                        enable,
                    )
                })
                .await?,
            )
        }
        "cmd_uninstall_plugin_safe" => {
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let clean =
                opt_bool(&args, "removeUnusedAutoDeps", "remove_unused_auto_deps").unwrap_or(false);
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.uninstall_plugin_safe(&plugin_id, clean)).await?)
        }
        "cmd_inspect_plugin_upgrade" => {
            let candidate: crate::plugins::PackageCatalogEntry =
                req_typed(&args, "candidate", "candidate")?;
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.inspect_plugin_upgrade(&candidate)).await?)
        }
        "cmd_apply_coordinated_plugin_upgrade" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let candidates: Vec<crate::plugins::PackageCatalogEntry> =
                req_typed(&args, "candidates", "candidates")?;
            let ovr =
                opt_bool(&args, "allowBreakingOverride", "allow_breaking_override").unwrap_or(false);
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.apply_coordinated_plugin_upgrade(space_id.as_deref(), &candidates, ovr)
                })
                .await?,
            )
        }
        "cmd_finalize_staged_plugin_upgrades" => {
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.finalize_staged_plugin_upgrades()).await?)
        }
        "cmd_rollback_plugin_upgrade" => {
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let svc = services.plugins.clone();
            to_val(run_blocking(move || svc.rollback_plugin_upgrade(&plugin_id)).await?)
        }
        "cmd_list_marketplace_catalog" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let index_url = opt_str(&args, "indexUrl", "index_url");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.list_marketplace_catalog(space_id.as_deref(), index_url.as_deref())
                })
                .await?,
            )
        }
        "cmd_sync_marketplace_index" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let index_url = opt_str(&args, "indexUrl", "index_url");
            to_val(
                services
                    .plugins
                    .sync_marketplace_index(space_id.as_deref(), index_url.as_deref())
                    .await?,
            )
        }
        "cmd_preview_marketplace_install" => {
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let version = opt_str(&args, "version", "version");
            let index_url = opt_str(&args, "indexUrl", "index_url");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.preview_marketplace_install(
                        &plugin_id,
                        version.as_deref(),
                        index_url.as_deref(),
                    )
                })
                .await?,
            )
        }
        "cmd_install_from_marketplace" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let version = opt_str(&args, "version", "version");
            let index_url = opt_str(&args, "indexUrl", "index_url");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.install_from_marketplace(
                        space_id.as_deref(),
                        &plugin_id,
                        version.as_deref(),
                        index_url.as_deref(),
                    )
                })
                .await?,
            )
        }
        "cmd_inspect_marketplace_upgrade" => {
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let version = opt_str(&args, "version", "version");
            let index_url = opt_str(&args, "indexUrl", "index_url");
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.inspect_marketplace_upgrade(
                        &plugin_id,
                        version.as_deref(),
                        index_url.as_deref(),
                    )
                })
                .await?,
            )
        }
        "cmd_upgrade_from_marketplace" => {
            let space_id = opt_str(&args, "spaceId", "space_id")
                .or_else(|| requested_space.map(str::to_string));
            let plugin_id = req_str(&args, "pluginId", "plugin_id")?;
            let version = opt_str(&args, "version", "version");
            let index_url = opt_str(&args, "indexUrl", "index_url");
            let ovr = opt_bool(&args, "allowBreakingOverride", "allow_breaking_override")
                .unwrap_or(false);
            let svc = services.plugins.clone();
            to_val(
                run_blocking(move || {
                    svc.upgrade_from_marketplace(
                        space_id.as_deref(),
                        &plugin_id,
                        version.as_deref(),
                        index_url.as_deref(),
                        ovr,
                    )
                })
                .await?,
            )
        }

        other => Err(AppError::with_detail(
            "remote.unknown_command",
            format!("Unsupported RPC command: {other}"),
        )),
    }
}

async fn run_bootstrap(
    services: &AppServices,
    requested_space: Option<&str>,
) -> AppResult<BootstrapPayload> {
    let svc_settings = services.settings.clone();
    let settings = run_blocking(move || svc_settings.get()).await?;
    let default_workspace = settings.default_workspace.clone();
    let sidecar = services.local_runtime.sidecar().clone();
    let runtime_dir = services.paths.runtime_dir.clone();
    let uploads_dir = services.paths.uploads_dir.to_string_lossy().into_owned();
    let ollama_url = settings.ollama_base_url.clone();
    let acp_agents = settings.acp_agents.clone();
    let provider_configs = settings.provider_configs.clone();
    let svc_db = services.clone();
    let requested_space_owned = requested_space.map(str::to_string);

    let providers_fut = tokio::task::spawn_blocking(move || {
        list_providers_with_context(
            Some(&sidecar),
            Some(&runtime_dir),
            &ollama_url,
            &acp_agents,
            Some(&provider_configs),
        )
    });
    let db_fut = tokio::task::spawn_blocking(move || -> AppResult<_> {
        let active_space_id = requested_space_owned
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| svc_db.spaces.active_space_id());
        let snapshot = svc_db.spaces.snapshot_for_space(&active_space_id)?;
        let agents = svc_db.agents.list()?;
        let skills = svc_db.vault.list_skills()?;
        Ok((snapshot, agents, skills))
    });

    let (providers_res, db_res) = tokio::join!(providers_fut, db_fut);
    let providers = providers_res.map_err(|e| AppError::internal(e.to_string()))?;
    let (snapshot, agents, skills) = db_res.map_err(|e| AppError::internal(e.to_string()))??;

    let cloud_auth = services.cloud_auth.get_state();

    Ok(BootstrapPayload {
        providers,
        default_workspace,
        uploads_dir,
        settings,
        active_space_id: snapshot.active_space_id,
        spaces: snapshot.spaces,
        space_summaries: snapshot.space_summaries,
        workspaces: snapshot.workspaces,
        project_docs: snapshot.project_docs,
        project_doc_proposals: snapshot.project_doc_proposals,
        agents,
        rooms: snapshot.rooms,
        memories: snapshot.memories,
        skills,
        work_orders: snapshot.work_orders,
        pending_interactions: snapshot.pending_interactions,
        cloud_auth,
    })
}

async fn run_list_providers(
    services: &AppServices,
) -> AppResult<Vec<crate::domain::provider::ProviderInfo>> {
    let svc_settings = services.settings.clone();
    let settings = run_blocking(move || svc_settings.get()).await?;
    let sidecar = services.local_runtime.sidecar().clone();
    let runtime_dir = services.paths.runtime_dir.clone();
    let ollama_url = settings.ollama_base_url;
    let acp_agents = settings.acp_agents;
    let provider_configs = settings.provider_configs;
    tokio::task::spawn_blocking(move || {
        list_providers_with_context(
            Some(&sidecar),
            Some(&runtime_dir),
            &ollama_url,
            &acp_agents,
            Some(&provider_configs),
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))
}

async fn run_get_provider_models(
    services: &AppServices,
    provider: String,
    refresh: bool,
) -> AppResult<crate::domain::provider::ProviderCatalog> {
    if !is_valid_provider(&provider) {
        return Err(AppError::invalid("provider.unsupported").with_param("provider", provider));
    }
    let svc_settings = services.settings.clone();
    let settings = run_blocking(move || svc_settings.get()).await.ok();
    let ollama_url = settings
        .as_ref()
        .map(|s| s.ollama_base_url.clone())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
    let runtime_dir = services.paths.runtime_dir.clone();
    let acp_agents = settings
        .as_ref()
        .map(|s| s.acp_agents.clone())
        .unwrap_or_default();
    let provider_configs = settings.map(|s| s.provider_configs).unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        get_provider_catalog_with_context(
            &provider,
            refresh,
            Some(&runtime_dir),
            &ollama_url,
            &acp_agents,
            Some(&provider_configs),
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))
}

fn to_val<T: Serialize>(v: T) -> AppResult<Value> {
    serde_json::to_value(v).map_err(Into::into)
}

fn get_arg<'a>(args: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    let obj = args.as_object()?;
    obj.get(camel).or_else(|| obj.get(snake))
}

fn req_str(args: &Value, camel: &str, snake: &str) -> AppResult<String> {
    get_arg(args, camel, snake)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| AppError::with_detail("remote.invalid_args", format!("Missing string arg `{camel}`")))
}

fn opt_str(args: &Value, camel: &str, snake: &str) -> Option<String> {
    get_arg(args, camel, snake)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn req_i64(args: &Value, camel: &str, snake: &str) -> AppResult<i64> {
    get_arg(args, camel, snake)
        .and_then(Value::as_i64)
        .ok_or_else(|| AppError::with_detail("remote.invalid_args", format!("Missing integer arg `{camel}`")))
}

fn opt_i64(args: &Value, camel: &str, snake: &str) -> Option<i64> {
    get_arg(args, camel, snake).and_then(Value::as_i64)
}

fn opt_bool(args: &Value, camel: &str, snake: &str) -> Option<bool> {
    get_arg(args, camel, snake).and_then(Value::as_bool)
}

fn req_typed<T: DeserializeOwned>(args: &Value, camel: &str, snake: &str) -> AppResult<T> {
    let val = get_arg(args, camel, snake)
        .cloned()
        .ok_or_else(|| AppError::with_detail("remote.invalid_args", format!("Missing arg `{camel}`")))?;
    serde_json::from_value(val)
        .map_err(|e| AppError::with_detail("remote.invalid_args", format!("Invalid `{camel}`: {e}")))
}

fn opt_typed<T: DeserializeOwned>(args: &Value, camel: &str, snake: &str) -> AppResult<Option<T>> {
    match get_arg(args, camel, snake) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => serde_json::from_value(val.clone())
            .map(Some)
            .map_err(|e| {
                AppError::with_detail("remote.invalid_args", format!("Invalid `{camel}`: {e}"))
            }),
    }
}
