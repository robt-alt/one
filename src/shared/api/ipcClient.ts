import { invoke } from "@tauri-apps/api/core";
import i18n from "@/i18n";
import type {
  Agent,
  AgentJournal,
  AppSettings,
  AppUpdateState,
  ArtifactPreview,
  Attachment,
  BootstrapPayload,
  CreateMilestoneInput,
  CreateWorkOrderInput,
  DeliverWorkOrderInput,
  DissolveRoomResult,
  DownloadTaskState,
  DriverDetectionInfo,
  HarnessConversation,
  HarnessPreview,
  HarnessSourceMeta,
  LocalFilePreview,
  LocalRuntimeStatus,
  MaintenanceRunState,
  Memory,
  MemoryReviewAction,
  Message,
  MessageReference,
  OllamaStatus,
  ProjectDoc,
  PromoteRoomDocResult,
  ProviderCatalog,
  ProviderInfo,
  ProviderInstallState,
  ProviderTestResult,
  ProviderUserConfig,
  QuickLaunchWorkOrderInput,
  ReworkWorkOrderInput,
  Room,
  RoomDoc,
  RoomMilestone,
  RuntimeInteractionRequest,
  RuntimeInteractionResponse,
  Skill,
  StorageReport,
  SyncDefaultNicknameResult,
  TopicIndexItem,
  UpdateMilestoneInput,
  WorkArtifact,
  WorkDeliveryResult,
  WorkOrder,
  Workspace,
} from "@/shared/types/domain";

export interface StructuredAppError {
  code?: string;
  params?: Record<string, unknown>;
  detail?: string;
}

/** Translate structured Rust `AppError` into the active UI locale. */
export function formatAppError(err: unknown): string {
  if (err && typeof err === "object") {
    const e = err as StructuredAppError;
    if (e.code) {
      const key = `errors:${e.code}` as const;
      if (i18n.exists(key)) {
        const params: Record<string, unknown> = { ...(e.params || {}), detail: e.detail || "" };
        if (typeof params.role_key === "string" && params.role_key.trim()) {
          const roleKey = params.role_key.trim().toLowerCase();
          params.role = String(
            i18n.t(`common:roles.${roleKey}.label` as never, {
              defaultValue: typeof params.role === "string" ? params.role : roleKey,
            } as never)
          );
        }
        return String(i18n.t(key as never, params as never));
      }
      return e.detail || e.code;
    }
    if ("message" in err && typeof (err as { message: unknown }).message === "string") {
      return (err as { message: string }).message;
    }
  }
  return typeof err === "string" ? err : String(err);
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (err) {
    throw new Error(formatAppError(err));
  }
}

export const ipc = {
  bootstrap: () => call<BootstrapPayload>("cmd_bootstrap"),
  listProviders: () => call<ProviderInfo[]>("cmd_list_providers"),
  getProviderModels: (provider: string, refresh = false) =>
    call<ProviderCatalog>("cmd_get_provider_models", { provider, refresh }),
  saveProviderConfig: (providerId: string, config: ProviderUserConfig) =>
    call<ProviderInfo>("cmd_save_provider_config", { providerId, config }),
  installProvider: (providerId: string) =>
    call<ProviderInstallState>("cmd_install_provider", { providerId }),
  uninstallProvider: (providerId: string) =>
    call<ProviderInstallState>("cmd_uninstall_provider", { providerId }),
  getProviderInstallState: (providerId: string) =>
    call<ProviderInstallState>("cmd_get_provider_install_state", { providerId }),
  launchProviderLogin: (providerId: string) =>
    call<string>("cmd_launch_provider_login", { providerId }),
  openProviderDocs: (providerId: string) =>
    call<void>("cmd_open_provider_docs", { providerId }),
  testProvider: (providerId: string) =>
    call<ProviderTestResult>("cmd_test_provider", { providerId }),

  // Workspaces
  listWorkspaces: () => call<Workspace[]>("cmd_list_workspaces"),
  createWorkspace: (input: {
    name: string;
    cwd: string;
    description?: string;
    parent_id?: string;
    setup_cmd?: string;
    verify_cmd?: string;
  }) => call<Workspace>("cmd_create_workspace", { input }),
  updateWorkspace: (
    workspaceId: string,
    patch: {
      name?: string;
      cwd?: string;
      description?: string;
      parent_id?: string;
      setup_cmd?: string;
      verify_cmd?: string;
    }
  ) => call<Workspace>("cmd_update_workspace", { workspaceId, patch }),
  deleteWorkspace: (workspaceId: string) =>
    call<boolean>("cmd_delete_workspace", { workspaceId }),

  // Project Space Documents
  listProjectDocs: (workspaceId?: string) =>
    call<ProjectDoc[]>("cmd_list_project_docs", { workspaceId: workspaceId || null }),
  createProjectDoc: (input: {
    workspace_id: string;
    parent_id?: number | null;
    node_type?: "doc" | "folder";
    title: string;
    category?: string;
    summary?: string;
    content?: string;
    source_room_id?: string;
    source_room_name?: string;
    source_msg_id?: number | null;
    author_name?: string;
  }) => call<ProjectDoc>("cmd_create_project_doc", { input }),
  createProjectDocDraft: (input: {
    workspace_id: string;
    parent_id?: number | null;
    node_type?: string;
    title: string;
    category?: string;
    summary?: string;
    content?: string;
    source_room_id?: string;
    source_room_name?: string;
    source_msg_id?: number | null;
    author_name?: string;
  }) => call<ProjectDoc>("cmd_create_project_doc_draft", { input }),
  updateProjectDoc: (
    docId: number,
    patch: {
      parent_id?: number | null;
      sort_order?: number;
      title?: string;
      category?: string;
      summary?: string;
      content?: string;
      source_room_id?: string;
      source_room_name?: string;
      source_msg_id?: number | null;
      author_name?: string;
      bump_version?: boolean;
    }
  ) => call<ProjectDoc>("cmd_update_project_doc", { docId, patch }),
  saveProjectDocDraft: (
    docId: number,
    patch: {
      parent_id?: number | null;
      title?: string;
      category?: string;
      summary?: string;
      content?: string;
    }
  ) => call<ProjectDoc>("cmd_save_project_doc_draft", { docId, patch }),
  publishProjectDoc: (
    docId: number,
    patch: {
      parent_id?: number | null;
      title?: string;
      category?: string;
      summary?: string;
      content?: string;
    }
  ) => call<ProjectDoc>("cmd_publish_project_doc", { docId, patch }),
  discardProjectDocDraft: (docId: number) =>
    call<ProjectDoc | null>("cmd_discard_project_doc_draft", { docId }),
  deleteProjectDoc: (docId: number) => call<boolean>("cmd_delete_project_doc", { docId }),

  // Room-Scoped Collaborative Documents (strictly isolated to room until user confirms promotion)
  listRoomDocs: (roomId: string, limit = 100) =>
    call<RoomDoc[]>("cmd_list_room_docs", { roomId, limit }),
  createRoomDoc: (
    roomId: string,
    input: {
      title: string;
      category?: string;
      summary?: string;
      content?: string;
      author_agent_id?: string;
      author_name?: string;
      source_msg_id?: number | null;
      parent_doc_id?: number | null;
      relation?: string;
    }
  ) => call<RoomDoc>("cmd_create_room_doc", { roomId, input }),
  updateRoomDoc: (
    roomId: string,
    docId: number,
    patch: {
      title?: string;
      category?: string;
      summary?: string;
      content?: string;
      author_agent_id?: string;
      author_name?: string;
      parent_doc_id?: number | null;
      relation?: string;
      bump_version?: boolean;
    }
  ) => call<RoomDoc>("cmd_update_room_doc", { roomId, docId, patch }),
  deleteRoomDoc: (roomId: string, docId: number) =>
    call<boolean>("cmd_delete_room_doc", { roomId, docId }),
  promoteRoomDoc: (
    roomId: string,
    docId: number,
    input: {
      workspace_id?: string;
      parent_id?: number | null;
      target_project_doc_id?: number | null;
      title?: string;
      category?: string;
      summary?: string;
      author_name?: string;
    }
  ) => call<PromoteRoomDocResult>("cmd_promote_room_doc", { roomId, docId, input }),

  // Agents
  listAgents: () => call<Agent[]>("cmd_list_agents"),
  createAgent: (input: Partial<Agent> & { name: string; provider: string }) =>
    call<Agent>("cmd_create_agent", { input }),
  updateAgent: (agentId: string, patch: Partial<Agent>) =>
    call<Agent>("cmd_update_agent", { agentId, patch }),
  deleteAgent: (agentId: string) => call<boolean>("cmd_delete_agent", { agentId }),
  openOrCreateDm: (agentId: string, workspaceId?: string) =>
    call<Room>("cmd_open_or_create_dm", { agentId, workspaceId: workspaceId || null }),

  // Rooms
  listRooms: () => call<Room[]>("cmd_list_rooms"),
  getRoom: (roomId: string) => call<Room>("cmd_get_room", { roomId }),
  openOrCreateSelfMemo: () => call<Room>("cmd_open_or_create_self_memo"),
  createRoom: (input: Record<string, unknown>) => call<Room>("cmd_create_room", { input }),
  updateRoom: (roomId: string, patch: Record<string, unknown>) =>
    call<Room>("cmd_update_room", { roomId, patch }),
  deleteRoom: (roomId: string) => call<boolean>("cmd_delete_room", { roomId }),
  dissolveRoom: (roomId: string) => call<DissolveRoomResult>("cmd_dissolve_room", { roomId }),
  markRoomRead: (roomId: string, upToMsgId = 0) =>
    call<Room>("cmd_mark_room_read", { roomId, upToMsgId }),
  addRoomMember: (roomId: string, agentId: string) =>
    call<Room>("cmd_add_room_member", { roomId, agentId }),
  removeRoomMember: (roomId: string, agentId: string) =>
    call<Room>("cmd_remove_room_member", { roomId, agentId }),
  setMemberNickname: (roomId: string, agentId: string, nickname: string) =>
    call<Room>("cmd_set_member_nickname", { roomId, agentId, nickname }),
  setRoomRoleLead: (roomId: string, agentId: string) =>
    call<Room>("cmd_set_room_role_lead", { roomId, agentId }),
  concludeRoleHuddle: (roomId: string) =>
    call<Room>("cmd_conclude_role_huddle", { roomId }),
  openPeerReviewHuddle: (roomId: string, msgId: number) =>
    call<Room>("cmd_open_peer_review_huddle", { roomId, msgId }),
  resetMemberSession: (roomId: string, agentId: string) =>
    call<Room>("cmd_reset_member_session", { roomId, agentId }),
  stopRoom: (roomId: string) => call<number>("cmd_stop_room", { roomId }),
  triggerMember: (roomId: string, agentId: string) =>
    call<boolean>("cmd_trigger_member", { roomId, agentId }),
  retryFailedMessage: (roomId: string, msgId: number) =>
    call<boolean>("cmd_retry_failed_message", { roomId, msgId }),

  // Room Memory & Milestones
  listRoomMilestones: (roomId: string) =>
    call<RoomMilestone[]>("cmd_list_room_milestones", { roomId }),
  createRoomMilestone: (roomId: string, input: CreateMilestoneInput) =>
    call<RoomMilestone>("cmd_create_room_milestone", { roomId, input }),
  updateRoomMilestone: (milestoneId: string, input: UpdateMilestoneInput) =>
    call<RoomMilestone>("cmd_update_room_milestone", { milestoneId, input }),
  deleteRoomMilestone: (milestoneId: string) =>
    call<boolean>("cmd_delete_room_milestone", { milestoneId }),

  // Personal Stage Reports & Weekly Rollups
  listRoomJournals: (roomId: string, agentId?: string | null, kind?: string | null) =>
    call<AgentJournal[]>("cmd_list_room_journals", {
      roomId,
      agentId: agentId || null,
      kind: kind || null,
    }),
  generateMemberStageReport: (roomId: string, agentId: string) =>
    call<AgentJournal>("cmd_generate_member_stage_report", { roomId, agentId }),
  generateRoomWeeklyRollup: (roomId: string, agentId?: string | null) =>
    call<AgentJournal[]>("cmd_generate_room_weekly_rollup", {
      roomId,
      agentId: agentId || null,
    }),
  deleteRoomJournal: (journalId: string) =>
    call<boolean>("cmd_delete_room_journal", { journalId }),
  updateRoomJournalDocs: (journalId: string, roomDocIds: number[]) =>
    call<AgentJournal>("cmd_update_room_journal_docs", { journalId, roomDocIds }),
  rolloverMemberSessionWithMemory: (roomId: string, agentId: string) =>
    call<Room>("cmd_rollover_member_session_with_memory", { roomId, agentId }),
  resolveGoalShift: (roomId: string, promptMsgId: number, action: "switch" | "keep") =>
    call<Room>("cmd_resolve_goal_shift", { roomId, promptMsgId, action }),

  // Messages & Topics
  listMessages: (roomId: string, afterId = 0, limit = 200) =>
    call<Message[]>("cmd_list_messages", { roomId, afterId, limit }),
  sendMessage: (
    roomId: string,
    input: {
      content: string;
      attachments?: Attachment[];
      references?: MessageReference[];
      trigger_all?: boolean;
    }
  ) => call<Message>("cmd_send_message", { roomId, input }),
  listRoomTopics: (roomId: string, limit = 24) =>
    call<TopicIndexItem[]>("cmd_list_room_topics", { roomId, limit }),
  getTopicMessages: (roomId: string, topicId: number) =>
    call<Message[]>("cmd_get_topic_messages", { roomId, topicId }),

  // Vault
  listMemories: (scope?: string, agentId?: string) =>
    call<Memory[]>("cmd_list_memories", { scope: scope || null, agentId: agentId || null }),
  createMemory: (input: Record<string, unknown>) => call<Memory>("cmd_create_memory", { input }),
  updateMemory: (memId: string, patch: Record<string, unknown>) =>
    call<Memory>("cmd_update_memory", { memId, patch }),
  reviewMemory: (
    memId: string,
    action: MemoryReviewAction,
    rootWorkspaceId?: string | null
  ) =>
    call<Memory>("cmd_review_memory", {
      memId,
      action,
      rootWorkspaceId: rootWorkspaceId || null,
    }),
  deleteMemory: (memId: string) => call<boolean>("cmd_delete_memory", { memId }),
  listSkills: () => call<Skill[]>("cmd_list_skills"),
  createSkill: (input: Record<string, unknown>) => call<Skill>("cmd_create_skill", { input }),
  updateSkill: (skillId: string, patch: Record<string, unknown>) =>
    call<Skill>("cmd_update_skill", { skillId, patch }),
  deleteSkill: (skillId: string) => call<boolean>("cmd_delete_skill", { skillId }),

  // Settings & Migration
  getSettings: () => call<AppSettings>("cmd_get_settings"),
  updateSettings: (patch: Partial<AppSettings>) => call<AppSettings>("cmd_update_settings", { patch }),
  applyAdminToAll: () => call<number>("cmd_apply_admin_to_all"),
  setDefaultUserNickname: (nickname: string) =>
    call<SyncDefaultNicknameResult>("cmd_set_default_user_nickname", { nickname }),
  importLegacyData: (sourceDir: string) =>
    call<{ migrated: boolean; source_dir: string; copied_files: number }>("cmd_import_legacy_data", {
      sourceDir,
    }),

  // Harness Importer
  listHarnessSessions: (source = "all", query = "", limit = 100) =>
    call<{ items: HarnessConversation[]; sources: HarnessSourceMeta[] }>("cmd_list_harness_sessions", {
      source,
      query,
      limit,
    }),
  previewHarnessSession: (source: string, sessionId: string, limit = 14) =>
    call<HarnessPreview>("cmd_preview_harness_session", { source, sessionId, limit }),
  importHarnessSession: (input: {
    source: string;
    session_id: string;
    agent_id?: string;
    room_name?: string;
    workspace_id?: string;
    workspace_cwd?: string;
  }) => call<Room>("cmd_import_harness_session", { input }),

  // Native Desktop Files & Folder Picker
  pickFolder: (initialDir?: string, title?: string) =>
    call<{ cancelled: boolean; path: string }>("cmd_pick_folder", {
      initialDir: initialDir || null,
      title: title || null,
    }),
  pickFile: (initialPath?: string, title?: string) =>
    call<{ cancelled: boolean; path: string }>("cmd_pick_file", {
      initialPath: initialPath || null,
      title: title || null,
    }),
  uploadFileBytes: (name: string, base64Data: string, mime?: string) =>
    call<Attachment>("cmd_upload_file_bytes", { name, base64Data, mime: mime || null }),
  uploadFilePath: (sourcePath: string) =>
    call<Attachment>("cmd_upload_file_path", { sourcePath }),
  openLink: (href: string, baseCwd?: string, appTarget?: string) =>
    call<void>("cmd_open_link", {
      href,
      baseCwd: baseCwd || null,
      appTarget: appTarget || null,
    }),
  readLocalFilePreview: (href: string, baseCwd?: string) =>
    call<LocalFilePreview>("cmd_read_local_file_preview", {
      href,
      baseCwd: baseCwd || null,
    }),

  // Local Small Model Runtime & Ollama
  getLocalRuntimeStatus: () => call<LocalRuntimeStatus>("cmd_get_local_runtime_status"),
  testOllama: (baseUrl?: string) =>
    call<OllamaStatus>("cmd_test_ollama", { baseUrl: baseUrl || null }),
  startBuiltinSetup: (modelId?: string, bindAdmin = true) =>
    call<DownloadTaskState>("cmd_start_builtin_setup", {
      modelId: modelId || null,
      bindAdmin,
    }),
  startOllamaPull: (modelName: string, bindAdmin = false) =>
    call<DownloadTaskState>("cmd_start_ollama_pull", { modelName, bindAdmin }),
  cancelLocalDownload: () => call<boolean>("cmd_cancel_local_download"),
  deleteManagedModel: (modelId: string) =>
    call<LocalRuntimeStatus>("cmd_delete_managed_model", { modelId }),
  configureAdmin: (input: {
    provider: string;
    model?: string;
    effort?: string;
    mark_onboarded?: boolean;
  }) => call<AppSettings>("cmd_configure_admin", { input }),
  completeAdminOnboarding: () => call<AppSettings>("cmd_complete_admin_onboarding"),

  // Storage & Scheduled Maintenance
  getStorageReport: () => call<StorageReport>("cmd_get_storage_report"),
  runCleanup: () => call<MaintenanceRunState>("cmd_run_cleanup"),
  getMaintenanceState: () => call<MaintenanceRunState>("cmd_get_maintenance_state"),

  // Desktop App Auto-Updater
  getAppUpdateState: () => call<AppUpdateState>("cmd_get_app_update_state"),
  checkAppUpdate: (silent?: boolean) =>
    call<AppUpdateState>("cmd_check_app_update", silent ? { silent: true } : undefined),
  installAppUpdate: () => call<AppUpdateState>("cmd_install_app_update"),

  // P2 Universal Work Execution Layer
  detectWorkDriver: (cwd: string) =>
    call<DriverDetectionInfo>("cmd_detect_work_driver", { cwd }),
  listWorkOrders: () => call<WorkOrder[]>("cmd_list_work_orders"),
  getWorkOrder: (orderId: string) => call<WorkOrder>("cmd_get_work_order", { orderId }),
  createWorkOrder: (input: CreateWorkOrderInput) =>
    call<WorkOrder>("cmd_create_work_order", { input }),
  quickLaunchWorkOrder: (input: QuickLaunchWorkOrderInput) =>
    call<WorkOrder>("cmd_quick_launch_work_order", { input }),
  approveWorkOrder: (orderId: string) =>
    call<WorkOrder>("cmd_approve_work_order", { orderId }),
  retryWorkOrderWithMode: (
    orderId: string,
    mode: "blank_sandbox" | "in_place",
    targetSubdir?: string
  ) =>
    call<WorkOrder>("cmd_retry_work_order_with_mode", {
      orderId,
      mode,
      targetSubdir: targetSubdir || null,
    }),
  reworkWorkOrder: (orderId: string, input: ReworkWorkOrderInput) =>
    call<WorkOrder>("cmd_rework_work_order", { orderId, input }),
  appendWorkReviewStage: (orderId: string, agentIds: string[]) =>
    call<WorkOrder>("cmd_append_work_review_stage", { orderId, agentIds }),
  readWorkArtifactPreview: (
    orderId: string,
    unitId: string,
    relativePath: string,
    checkpointId?: string | null
  ) =>
    call<ArtifactPreview>("cmd_read_work_artifact_preview", {
      orderId,
      unitId,
      relativePath,
      checkpointId: checkpointId || null,
    }),
  listCheckpointArtifacts: (checkpointId: string) =>
    call<WorkArtifact[]>("cmd_list_checkpoint_artifacts", { checkpointId }),
  restoreWorkCheckpoint: (orderId: string, unitId: string, checkpointId: string) =>
    call<WorkOrder>("cmd_restore_work_checkpoint", { orderId, unitId, checkpointId }),
  deliverWorkOrder: (orderId: string, input: DeliverWorkOrderInput) =>
    call<WorkDeliveryResult>("cmd_deliver_work_order", { orderId, input }),
  stopWorkOrder: (orderId: string) => call<WorkOrder>("cmd_stop_work_order", { orderId }),
  cancelWorkOrder: (orderId: string, cleanupSandboxes = true) =>
    call<WorkOrder>("cmd_cancel_work_order", { orderId, cleanupSandboxes }),
  deleteWorkOrder: (orderId: string) =>
    call<boolean>("cmd_delete_work_order", { orderId }),
  openWorkExternally: (
    orderId: string,
    unitId: string,
    relativePath?: string | null,
    appTarget = "default"
  ) =>
    call<void>("cmd_open_work_externally", {
      orderId,
      unitId,
      relativePath: relativePath || null,
      appTarget,
    }),

  // Runtime Interactive Approval & UserInput Pass-Through
  listPendingInteractions: () =>
    call<RuntimeInteractionRequest[]>("cmd_list_pending_interactions"),
  respondRuntimeInteraction: (requestId: string, response: RuntimeInteractionResponse) =>
    call<boolean>("cmd_respond_runtime_interaction", { requestId, response }),
};
