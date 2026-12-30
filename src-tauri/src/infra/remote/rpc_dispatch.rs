use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

use crate::application::memory::journal_service::StageGenerationOutcome;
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
use crate::infra::desktop::opener;
use crate::infra::files::upload_store::{save_bytes_upload, save_path_upload};
use crate::infra::providers::catalog::get_provider_catalog_with_context;
use crate::infra::providers::registry::{is_valid_provider, list_providers_with_context};
use crate::infra::remote::auth::RemoteAuthManager;
use crate::infra::sqlite::legacy_migration::import_from_legacy_dir;
use crate::ipc::bootstrap::BootstrapPayload;
use crate::ipc::importer::HarnessListPayload;
use crate::ipc::local_runtime::ConfigureAdminInput;
use crate::ipc::run_blocking;
use crate::shared::error::{AppError, AppResult};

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
/// commands with both camelCase and snake_case parameter compatibility and `client_msg_id` idempotency.
pub async fn dispatch(
    services: &AppServices,
    auth: &Arc<RemoteAuthManager>,
    cmd: &str,
    args: Value,
) -> AppResult<Value> {
    match cmd {
        // Bootstrap & Providers
        "cmd_bootstrap" => to_val(run_bootstrap(services).await?),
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
        "cmd_launch_provider_login" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            let svc = services.provider_setup.clone();
            to_val(run_blocking(move || svc.launch_login(&provider_id)).await?)
        }
        "cmd_open_provider_docs" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            let svc = services.provider_setup.clone();
            run_blocking(move || svc.open_docs(&provider_id)).await?;
            Ok(Value::Null)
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
        "cmd_switch_space" => {
            let space_id = req_str(&args, "spaceId", "space_id")?;
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.switch(&space_id)).await?)
        }
        "cmd_delete_space" => {
            let space_id = req_str(&args, "spaceId", "space_id")?;
            let svc = services.spaces.clone();
            to_val(run_blocking(move || svc.delete(&space_id)).await?)
        }

        // Workspaces
        "cmd_list_workspaces" => {
            let svc = services.workspaces.clone();
            to_val(run_blocking(move || svc.list()).await?)
        }
        "cmd_create_workspace" => {
            let input: CreateWorkspaceInput = req_typed(&args, "input", "input")?;
            let svc = services.workspaces.clone();
            to_val(run_blocking(move || svc.create(&input)).await?)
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
                        None => svc.list_all(),
                    }
                })
                .await?,
            )
        }
        "cmd_create_project_doc" => {
            let input: CreateProjectDocInput = req_typed(&args, "input", "input")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.create(&input)).await?)
        }
        "cmd_create_project_doc_draft" => {
            let input: CreateProjectDocInput = req_typed(&args, "input", "input")?;
            let svc = services.project_docs.clone();
            to_val(run_blocking(move || svc.create_draft(&input)).await?)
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
            let doc_id = opt_i64(&args, "docId", "doc_id");
            let status = opt_str(&args, "status", "status");
            let svc = services.project_docs.clone();
            to_val(
                run_blocking(move || svc.list_proposals(doc_id, status.as_deref())).await?,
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
            let agent_id = req_str(&args, "agentId", "agent_id")?;
            let workspace_id = opt_str(&args, "workspaceId", "workspace_id");
            let svc = services.agents.clone();
            to_val(
                run_blocking(move || {
                    svc.open_or_create_dm(&agent_id, workspace_id.as_deref().unwrap_or(""))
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
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.list()).await?)
        }
        "cmd_get_room" => {
            let room_id = req_str(&args, "roomId", "room_id")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.get(&room_id)).await?)
        }
        "cmd_open_or_create_self_memo" => {
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.open_or_create_self_memo()).await?)
        }
        "cmd_create_room" => {
            let input: CreateRoomInput = req_typed(&args, "input", "input")?;
            let svc = services.rooms.clone();
            to_val(run_blocking(move || svc.create(&input)).await?)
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
            let scope = opt_str(&args, "scope", "scope");
            let agent_id = opt_str(&args, "agentId", "agent_id");
            let svc = services.vault.clone();
            to_val(
                run_blocking(move || svc.list_memories(scope.as_deref(), agent_id.as_deref()))
                    .await?,
            )
        }
        "cmd_create_memory" => {
            let input: CreateMemoryInput = req_typed(&args, "input", "input")?;
            let svc = services.vault.clone();
            to_val(run_blocking(move || svc.create_memory(&input)).await?)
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
            let source_path = req_str(&args, "sourcePath", "source_path")?;
            let dir = services.paths.uploads_dir.clone();
            to_val(
                run_blocking(move || save_path_upload(&dir, &PathBuf::from(source_path.trim())))
                    .await?,
            )
        }
        "cmd_read_local_file_preview" => {
            let href = req_str(&args, "href", "href")?;
            let base_cwd = opt_str(&args, "baseCwd", "base_cwd");
            to_val(
                run_blocking(move || opener::read_local_file_preview(&href, base_cwd.as_deref()))
                    .await?,
            )
        }
        "cmd_open_link" => {
            let href = req_str(&args, "href", "href")?;
            let base_cwd = opt_str(&args, "baseCwd", "base_cwd");
            let app_target = opt_str(&args, "appTarget", "app_target");
            run_blocking(move || {
                opener::open_markdown_link(&href, base_cwd.as_deref(), app_target.as_deref())
            })
            .await?;
            Ok(Value::Null)
        }

        // Workbench / Work Orders
        "cmd_detect_work_driver" => {
            let cwd = req_str(&args, "cwd", "cwd")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || Ok(svc.detect_driver(&cwd))).await?)
        }
        "cmd_list_work_orders" => {
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.list_orders()).await?)
        }
        "cmd_get_work_order" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.get_order(&order_id)).await?)
        }
        "cmd_create_work_order" => {
            let input: CreateWorkOrderInput = req_typed(&args, "input", "input")?;
            let svc = services.work.clone();
            to_val(run_blocking(move || svc.create_order(&input)).await?)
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
        "cmd_open_work_externally" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let unit_id = req_str(&args, "unitId", "unit_id")?;
            let relative_path = opt_str(&args, "relativePath", "relative_path");
            let target =
                opt_str(&args, "appTarget", "app_target").unwrap_or_else(|| "default".to_string());
            let svc = services.work.clone();
            run_blocking(move || {
                svc.open_unit_externally(&order_id, &unit_id, relative_path.as_deref(), &target)
            })
            .await?;
            Ok(Value::Null)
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

        other => Err(AppError::with_detail(
            "remote.unknown_command",
            format!("Unsupported RPC command: {other}"),
        )),
    }
}

async fn run_bootstrap(services: &AppServices) -> AppResult<BootstrapPayload> {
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
        let active_space_id = svc_db.spaces.active_space_id();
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
