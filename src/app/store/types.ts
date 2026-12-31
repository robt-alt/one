import type { StateCreator } from "zustand";
import type { DocCollaboratorPresence } from "@/features/projectSpace/docPresence";
import type {
  SavedTaskDraft,
  TaskColumnKey,
  TaskOrderMeta,
} from "@/features/work/taskProjection";
import type { UserProfile } from "@/shared/utils/userProfile";
import type {
  Agent,
  AgentShareConfig,
  AgentSquad,
  AiWorkflowDraft,
  AppSettings,
  AppUpdateState,
  AutomationSubView,
  BorrowedAgentLease,
  CloudAuthState,
  ConnectionStatus,
  CreateSpaceInput,
  DomainEventPayload,
  DownloadTaskState,
  ExternalNotifChannel,
  HumanMember,
  HumanTeam,
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
  LiveWorkUnitState,
  LocalFileDockTarget,
  LocalRuntimeStatus,
  MaintenanceRunState,
  Memory,
  MemoryScope,
  Message,
  MessageReference,
  MilestonePrefill,
  MobilePaneView,
  NavTab,
  PartialRunSelection,
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocNodeType,
  ProjectDocProposal,
  ProviderInfo,
  ProviderInstallState,
  RemoteEdgeWorkerStatus,
  RemoteNodeInfo,
  RemoteTunnelStatus,
  Room,
  RoomDoc,
  RoomDocDockTarget,
  RoomMemoryTab,
  RuntimeInteractionRequest,
  RuntimeInteractionResponse,
  ScheduleActionKind,
  ScheduleCycle,
  ScheduleMissPolicy,
  ScheduleRule,
  Skill,
  Space,
  SpaceSnapshot,
  SpaceSummary,
  TeamSubView,
  TeamWorkspaceSnapshot,
  TransportMode,
  UpdateSpaceInput,
  VaultSelection,
  VaultSubTab,
  WorkflowDefinition,
  WorkflowEditorMode,
  WorkflowRun,
  WorkflowRunConfirmAction,
  WorkflowStep,
  WorkflowStepKind,
  WorkOrder,
  Workspace,
} from "@/shared/types/domain";

export interface ToastItem {
  id: number;
  text: string;
}

export interface CreateWorkOrderDocCitation {
  docId: number;
  docVersion: number;
  quote?: string;
}

export interface CreateWorkOrderPrefill {
  draftId?: string;
  squadId?: string;
  designatedMemberIds?: string[];
  title?: string;
  brief?: string;
  rootWorkspaceId?: string;
  roomId?: string;
  sourceMsgId?: number;
  sourceDocIds?: number[];
  docCitation?: CreateWorkOrderDocCitation;
  suggestedRoles?: string[];
  initialPickerMode?: "owner" | "agent";
}

export type { DocContextWeight } from "@/shared/types/domain";

export interface ChiefChatPrefill {
  workspaceId?: string | null;
  prompt?: string;
  docIds?: number[];
}

export type ActiveModal =
  | null
  | { type: "space"; existing: Space | null }
  | { type: "workspace"; existing: Workspace | null; initialParentId?: string }
  | {
      type: "projectDoc";
      existing: ProjectDoc | null;
      workspaceId: string;
      initialParentId?: number | null;
      initialNodeType?: ProjectDocNodeType;
      prefill?: {
        title?: string;
        category?: ProjectDocCategory;
        summary?: string;
        content?: string;
        source_room_id?: string;
        source_room_name?: string;
        source_msg_id?: number;
        author_name?: string;
      };
    }
  | { type: "promoteRoomDoc"; roomDoc: RoomDoc; room: Room }
  | { type: "agent"; existing: Agent }
  | { type: "agentTemplate" }
  | { type: "humanTeam"; existing: HumanTeam | null; initialMode?: "create" | "join" }
  | { type: "createGroup"; initialWorkspaceId?: string }
  | { type: "addMembers"; roomId: string }
  | { type: "memberDetail"; roomId: string; agentId: string }
  | { type: "userProfile"; roomId?: string; openDevices?: boolean }
  | { type: "shortcuts" }
  | { type: "importHarness" }
  | {
      type: "memory";
      existing: Memory | null;
      prefill?: {
        title?: string;
        content?: string;
        scope?: MemoryScope;
        agent_id?: string | null;
        root_workspace_id?: string;
        source_room_id?: string;
        source_msg_id?: number;
      };
    }
  | { type: "skill"; existing: Skill | null }
  | { type: "topicDetail"; roomId: string; topicId: number }
  | { type: "adminOnboarding" }
  | {
      type: "createWorkOrder";
      prefill?: CreateWorkOrderPrefill;
    }
  | {
      type: "confirm";
      title: string;
      message: string;
      danger?: boolean;
      confirmLabel?: string;
      onConfirm: () => Promise<void> | void;
    };

export type BootstrapStage = "connecting" | "loading_data" | "loading_room";
export type PulseDrawerTab = "approvals" | "tasks" | "lessons";
export type SettingsNavId = "general" | "secretary" | "notifications" | "security";
export type AppsMode = "installed" | "marketplace";
export type AppsMarketplaceType = "featured" | "plugins" | "skills";
export type AppsMarketplaceScene =
  | "all"
  | "designVideo"
  | "engineering"
  | "knowledge"
  | "data"
  | "marketing";
export type TasksViewMode = "board" | "list";
export type TasksColumnFilter = "all" | TaskColumnKey;

export interface UiSlice {
  tab: NavTab;
  mobileView: MobilePaneView;
  transportMode: TransportMode;
  connectionStatus: ConnectionStatus;
  remoteServerUrl: string;
  remoteConnectionError: string;
  remoteSetupOpen: boolean;
  cloudLoginOpen: boolean;
  cloudLoginOptions: { initialServerUrl?: string; reason?: string } | null;
  teamOnboardingOpen: boolean;
  localModeChosen: boolean;
  remoteTunnelStatus: RemoteTunnelStatus | null;
  remoteNodes: RemoteNodeInfo[];
  remoteEdgeStatus: RemoteEdgeWorkerStatus | null;
  vaultSubTab: VaultSubTab;
  vaultSelection: VaultSelection;
  searchQuery: string;
  userProfile: UserProfile;
  activeAgentId: string | null;
  teamSubView: TeamSubView;
  activeHumanTeamId: string | null;
  agentSquads: AgentSquad[];
  agentShareConfigs: Record<string, AgentShareConfig>;
  borrowedLeases: BorrowedAgentLease[];
  humanTeams: HumanTeam[];
  humanMembers: HumanMember[];
  externalNotifChannels: ExternalNotifChannel[];
  knowledgeSubView: "docs" | "experiences";
  knowledgeExpRootFilter: string | null;
  settingsNav: SettingsNavId;
  appsMode: AppsMode;
  appsMarketplaceType: AppsMarketplaceType;
  appsMarketplaceScene: AppsMarketplaceScene;
  appsMarketplaceQuery: string;
  tasksViewMode: TasksViewMode;
  tasksColumnFilter: TasksColumnFilter;
  tasksColumnFocusSeq: number;
  tasksWorkspaceFilter: string | null;
  tasksSearchQuery: string;
  taskDrafts: SavedTaskDraft[];
  settingsDrawerOpen: boolean;
  memoryDrawerOpen: boolean;
  pulseDrawerOpen: boolean;
  pulseDrawerTab: PulseDrawerTab;
  newChatWorkspaceId: string | null;
  newChatPrefill: ChiefChatPrefill | null;
  memoryDrawerTab: RoomMemoryTab;
  milestonePrefill: MilestonePrefill | null;
  /** Global unified sidebar pinned state shared across all desktop modules. */
  sidebarPinned: boolean;
  leftSidebarOverrideOpen: boolean;
  collapsedWorkspaces: string[];
  activeModal: ActiveModal;
  setupProviderId: string | null;
  localModelsModalTab: "gguf" | "ollama" | null;
  lightboxUrl: string | null;
  toasts: ToastItem[];

  syncDocumentTitle: () => void;
  updateUserProfile: (patch: Partial<UserProfile>) => void;
  setTab: (tab: NavTab) => void;
  setMobileView: (view: MobilePaneView) => void;
  syncConnectionState: (patch: {
    transportMode: TransportMode;
    connectionStatus: ConnectionStatus;
    remoteServerUrl: string;
    remoteConnectionError: string;
  }) => void;
  openRemoteSetup: () => void;
  closeRemoteSetup: () => void;
  openCloudLogin: (options?: { initialServerUrl?: string; reason?: string }) => void;
  closeCloudLogin: () => void;
  openTeamOnboarding: () => void;
  closeTeamOnboarding: () => void;
  chooseLocalMode: () => void;
  setRemoteTunnelStatus: (status: RemoteTunnelStatus | null) => void;
  setRemoteNodes: (nodes: RemoteNodeInfo[]) => void;
  setRemoteEdgeStatus: (status: RemoteEdgeWorkerStatus | null) => void;
  setVaultSubTab: (sub: VaultSubTab) => void;
  setVaultSelection: (sel: VaultSelection) => void;
  openProjectVault: (rootWorkspaceId?: string | null) => void;
  setSearchQuery: (q: string) => void;
  setSettingsDrawerOpen: (open: boolean) => void;
  setPulseDrawerOpen: (open: boolean) => void;
  openPulseDrawer: (tab?: PulseDrawerTab) => void;
  startNewChiefChat: (
    workspaceId?: string | null,
    prefill?: { prompt?: string; docIds?: number[] } | null
  ) => void;
  clearNewChatPrefill: () => void;
  openMemoryDrawer: (tab?: RoomMemoryTab, prefill?: MilestonePrefill | null) => void;
  closeMemoryDrawer: () => void;
  clearMilestonePrefill: () => void;
  toggleSidebarPinned: () => void;
  setSidebarPinned: (pinned: boolean) => void;
  setLeftSidebarOverrideOpen: (open: boolean) => void;
  toggleWorkspaceCollapsed: (wsId: string) => void;
  expandWorkspaces: (wsIds: string[]) => void;
  selectAgent: (agentId: string | null) => void;
  setTeamSubView: (view: TeamSubView) => void;
  setActiveHumanTeamId: (teamId: string | null) => void;
  openTeamCliAccess: () => void;
  openTeamLocalModels: (tab?: "gguf" | "ollama") => void;
  closeTeamLocalModels: () => void;
  saveAgentSquad: (squad: AgentSquad) => void;
  deleteAgentSquad: (squadId: string) => void;
  setAgentShareConfig: (cfg: AgentShareConfig) => void;
  addBorrowedLease: (lease: BorrowedAgentLease) => void;
  removeBorrowedLease: (leaseId: string) => void;
  saveExternalNotifChannel: (channel: ExternalNotifChannel) => void;
  deleteExternalNotifChannel: (channelId: string) => void;
  setKnowledgeSubView: (view: "docs" | "experiences", rootWorkspaceId?: string | null) => void;
  setSettingsNav: (nav: SettingsNavId) => void;
  setAppsMode: (mode: AppsMode) => void;
  setAppsMarketplaceType: (type: AppsMarketplaceType) => void;
  setAppsMarketplaceScene: (scene: AppsMarketplaceScene) => void;
  setAppsMarketplaceQuery: (query: string) => void;
  setTasksViewMode: (mode: TasksViewMode) => void;
  setTasksColumnFilter: (filter: TasksColumnFilter) => void;
  setTasksWorkspaceFilter: (workspaceId: string | null) => void;
  setTasksSearchQuery: (query: string) => void;
  saveTaskDraft: (draft: SavedTaskDraft) => void;
  deleteTaskDraft: (draftId: string) => void;
  saveTaskOrderMeta: (orderId: string, patch: Partial<TaskOrderMeta>) => Promise<void>;
  openProviderSetup: (providerId: string) => void;
  closeProviderSetup: () => void;
  openModal: (modal: ActiveModal) => void;
  closeModal: () => void;
  openLightbox: (url: string | null) => void;
  toast: (text: string) => void;
}

export interface ChatSlice {
  rooms: Room[];
  activeRoomId: string | null;
  messages: Message[];
  jumpTarget: { roomId: string; msgId: number; nonce: number } | null;
  composerDraft: string;
  composerRefsByRoom: Record<string, MessageReference[]>;
  thinkingByRoom: Record<string, string[]>;
  roomBusyStartedAt: Record<string, number>;
  liveTraces: Record<number, Record<string, LiveThinkingEntry>>;
  adminRoutingByTrace: Record<number, LiveAdminRoutingEntry>;
  roomMemoryRevisionByRoom: Record<string, number>;

  setComposerDraft: (text: string) => void;
  appendToComposer: (text: string) => void;
  setRoomComposerRefs: (roomId: string, refs: MessageReference[]) => void;
  selectRoom: (roomId: string) => Promise<void>;
  jumpToMessage: (roomId: string, msgId?: number | null) => Promise<void>;
  clearJumpTarget: () => void;
  clearActiveRoom: () => void;
  markRoomRead: (roomId: string, upToMsgId?: number) => Promise<void>;
  openDmWithAgent: (agentId: string, workspaceId?: string) => Promise<void>;
  openOrCreateSelfMemo: () => Promise<void>;
}

export interface ProjectSpaceSlice {
  workspaces: Workspace[];
  projectDocs: ProjectDoc[];
  projectDocProposals: ProjectDocProposal[];
  roomDocsByRoom: Record<string, RoomDoc[]>;
  roomDocDockTarget: RoomDocDockTarget | null;
  activeProjectSpaceRootId: string | null;
  projectSpaceDrawerOpen: boolean;
  projectSpaceSelectedDocId: number | null;
  localFileDockTarget: LocalFileDockTarget | null;
  localFileDockHistory: LocalFileDockTarget[];
  dismissedDocCitations: Record<string, number>;
  remoteDocPresences: DocCollaboratorPresence[];

  dismissDocCitation: (docId: number, roomId?: string | null) => void;
  setRemoteDocPresences: (presences: DocCollaboratorPresence[]) => void;
  openProjectSpace: (rootWorkspaceId: string, docId?: number | null) => void;
  backToProjectSpaceHome: () => void;
  closeProjectSpace: () => void;
  openProjectSpaceDrawer: (docId?: number | null) => void;
  closeProjectSpaceDrawer: () => void;
  selectProjectSpaceDoc: (docId: number | null) => void;
  upsertProjectDoc: (doc: ProjectDoc) => void;
  setProjectDocProposals: (proposals: ProjectDocProposal[]) => void;
  setRoomDocs: (roomId: string, docs: RoomDoc[]) => void;
  upsertRoomDoc: (doc: RoomDoc) => void;
  removeRoomDoc: (roomId: string, docId: number) => void;
  openRoomDocDock: (roomId: string, docId: number) => void;
  closeRoomDocDock: () => void;
  openLocalFileDock: (href: string, baseCwd?: string, pushHistory?: boolean) => void;
  goBackLocalFileDock: () => void;
  closeLocalFileDock: () => void;
}

export interface WorkSlice {
  workOrders: WorkOrder[];
  pendingInteractions: RuntimeInteractionRequest[];
  workDeliveryDrawerOpen: boolean;
  activeWorkOrderId: string | null;
  activeWorkOrderLayer: "l1" | "l2";
  liveWorkProgress: Record<string, LiveWorkUnitState>;
  workUnitLogs: Record<string, LiveWorkUnitState>;
  workOrderStartedAt: Record<string, number>;

  openWorkDeliveryDock: (orderId?: string | null) => void;
  closeWorkDeliveryDock: () => void;
  selectWorkOrder: (orderId: string | null) => void;
  setActiveWorkOrderLayer: (layer: "l1" | "l2") => void;
  openWorkOrderInHub: (orderId: string, layer?: "l1" | "l2") => void;
  respondRuntimeInteraction: (
    requestId: string,
    response: RuntimeInteractionResponse
  ) => Promise<boolean>;
}

export interface PlatformSlice {
  ready: boolean;
  bootstrapping: boolean;
  bootstrapStage: BootstrapStage;
  bootstrapError: string | null;
  providers: ProviderInfo[];
  defaultWorkspace: string;
  uploadsDir: string;
  settings: AppSettings;
  activeSpaceId: string;
  spaces: Space[];
  spaceSummaries: SpaceSummary[];
  switchingSpace: boolean;
  agents: Agent[];
  memories: Memory[];
  skills: Skill[];
  localRuntime: LocalRuntimeStatus | null;
  downloadState: DownloadTaskState | null;
  providerInstallStates: Record<string, ProviderInstallState>;
  providerInstallStartedAt: Record<string, number>;
  maintenanceState: MaintenanceRunState | null;
  maintenanceStartedAt: number;
  appUpdateState: AppUpdateState | null;
  appUpdateStartedAt: number;
  cloudAuth: CloudAuthState;
  cloudTeamsLoading: boolean;
  cloudTeamsSynced: boolean;
  cloudTeamsError: string | null;

  bootstrap: () => Promise<void>;
  applySpaceSnapshot: (snapshot: SpaceSnapshot) => void;
  switchSpace: (spaceId: string) => Promise<void>;
  createSpace: (input: CreateSpaceInput, switchAfter?: boolean) => Promise<Space>;
  updateSpace: (spaceId: string, patch: UpdateSpaceInput) => Promise<Space>;
  deleteSpace: (spaceId: string) => Promise<void>;
  refreshSpaceSummaries: () => Promise<void>;
  setCloudAuth: (auth: CloudAuthState) => void;
  refreshCloudTeams: () => Promise<TeamWorkspaceSnapshot | null>;
  cloudLogout: () => Promise<void>;
  refreshLocalRuntime: (force?: boolean) => Promise<void>;
  refreshAppUpdateState: () => Promise<void>;
  clearDownloadState: () => void;
  dismissProviderInstall: (providerId: string) => void;
  dismissMaintenanceState: () => void;
  dismissAppUpdateError: () => void;
  refreshProviders: () => Promise<void>;
}

export interface SaveScheduleRuleInput {
  id?: string;
  cycle: ScheduleCycle;
  weekdays: number[];
  dayOfMonth: number;
  time: string;
  timezone?: string;
  actionKind: ScheduleActionKind;
  workflowId?: string;
  workflowName?: string;
  agentId?: string;
  agentName?: string;
  instructionText?: string;
  taskTitle?: string;
  taskProjectId?: string;
  taskProjectName?: string;
  taskAssigneeId?: string;
  initialInputTemplate?: string;
  deliveryNote?: string;
  missPolicy: ScheduleMissPolicy;
}

export interface AutomationSlice {
  automationSubView: AutomationSubView;
  activeWorkflowId: string | null;
  activeWorkflowRunId: string | null;
  workflowEditorMode: WorkflowEditorMode;
  automationSearchQuery: string;
  scheduleDrawerOpen: boolean;
  editingScheduleId: string | null;
  workflows: WorkflowDefinition[];
  workflowRuns: WorkflowRun[];
  scheduleRules: ScheduleRule[];
  aiWorkflowDrafts: AiWorkflowDraft[];
  automationRunSeq: number;

  syncAutomationForSpace: (spaceId: string) => void;
  setAutomationSubView: (subView: AutomationSubView) => void;
  setAutomationSearchQuery: (query: string) => void;
  openWorkflowEditor: (workflowId: string, mode?: WorkflowEditorMode) => void;
  closeWorkflowEditor: () => void;
  setWorkflowEditorMode: (mode: WorkflowEditorMode) => void;
  openWorkflowRun: (runId: string) => void;
  closeWorkflowRun: () => void;
  openScheduleDrawer: (scheduleId?: string | null) => void;
  closeScheduleDrawer: () => void;
  createWorkflowFromInput: (input: {
    mode: "chat" | "blank";
    name?: string;
    description?: string;
    prompt?: string;
  }) => WorkflowDefinition;
  updateWorkflow: (
    workflowId: string,
    updater: (wf: WorkflowDefinition) => WorkflowDefinition
  ) => void;
  publishWorkflow: (workflowId: string) => void;
  deleteWorkflow: (workflowId: string) => void;
  updateWorkflowStep: (
    workflowId: string,
    stepId: string,
    updater: (step: WorkflowStep) => WorkflowStep
  ) => void;
  insertWorkflowStep: (
    workflowId: string,
    target:
      | { scope: "trunk"; index: number }
      | { scope: "route"; conditionStepId: string; routeId: string; index: number }
      | { scope: "parallel_branch"; parallelStepId: string; branchId: string; index: number },
    kind: WorkflowStepKind
  ) => string;
  splitWorkflowTrunkBranch: (
    workflowId: string,
    target:
      | number
      | { scope: "trunk"; afterIndex: number }
      | { scope: "route"; conditionStepId: string; routeId: string; afterIndex: number }
      | { scope: "parallel_branch"; parallelStepId: string; branchId: string; afterIndex: number },
    kind: WorkflowStepKind,
    forkKind?: "parallel" | "condition"
  ) => string;
  appendWorkflowConditionRoute: (
    workflowId: string,
    conditionStepId: string,
    kind: WorkflowStepKind
  ) => string;
  appendWorkflowParallelLane: (
    workflowId: string,
    parallelStepId: string,
    kind: WorkflowStepKind
  ) => string;
  convertWorkflowForkKind: (
    workflowId: string,
    stepId: string,
    targetKind: "parallel" | "condition"
  ) => void;
  removeWorkflowStep: (workflowId: string, stepId: string) => void;
  reorderWorkflowTrunk: (workflowId: string, fromIndex: number, toIndex: number) => void;
  applyNaturalEditToWorkflow: (workflowId: string, prompt: string) => Promise<string | null>;
  importExampleWorkflows: () => void;
  refreshWorkflowRun: (runId: string) => Promise<void>;
  adoptAiWorkflowDraft: (draftId: string) => void;
  dismissAiWorkflowDraft: (draftId: string) => void;
  startWorkflowRun: (workflowId: string, partial?: PartialRunSelection) => string | null;
  resumeInterruptedRun: (runId: string) => void;
  discardInterruptedRun: (runId: string) => void;
  submitRunConfirmation: (
    runId: string,
    payload: {
      waitId?: string;
      materialSetId?: string;
      expectedRevision?: number;
      decision?: "approve" | "reject" | "rework";
      reworkTargetNodeIds?: string[];
      draftTitle: string;
      draftBody: string;
      actions: WorkflowRunConfirmAction[];
    }
  ) => void;
  returnRunForRevision: (
    runId: string,
    opts?: {
      waitId?: string;
      materialSetId?: string;
      expectedRevision?: number;
      reworkTargetNodeIds?: string[];
      feedback?: string;
    }
  ) => void;
  cancelWorkflowRun: (runId: string) => void;
  saveScheduleRule: (input: SaveScheduleRuleInput) => void;
  toggleScheduleRule: (ruleId: string, enabled: boolean) => void;
  deleteScheduleRule: (ruleId: string) => void;
  triggerScheduleOnce: (ruleId: string, isCatchUp?: boolean) => void;
}

export type AppState = UiSlice &
  ChatSlice &
  ProjectSpaceSlice &
  WorkSlice &
  AutomationSlice &
  PlatformSlice & {
    handleDomainEvent: (payload: DomainEventPayload) => Promise<void>;
  };

export type AppSliceCreator<T> = StateCreator<AppState, [], [], T>;
export type StoreSet = Parameters<AppSliceCreator<unknown>>[0];
export type StoreGet = Parameters<AppSliceCreator<unknown>>[1];

export const INITIAL_SETTINGS: AppSettings = {
  locale: "zh-CN",
  default_workspace: "",
  default_auto_relay: true,
  default_max_hops: 0,
  default_admin_enabled: true,
  default_admin_agent_id: "",
  default_admin_provider: "agy",
  default_admin_model: "",
  default_admin_effort: "",
  ollama_base_url: "http://127.0.0.1:11434",
  builtin_model_id: "qwen2.5-1.5b",
  admin_onboarding_completed: true,
  doc_citation_ttl_minutes: 30,
  auto_cleanup_enabled: true,
  log_retention_days: 7,
  last_cleanup_at: 0,
  user_avatar_url: "",
  default_user_nickname: "",
  work_autonomy_policy: "gate_start_and_deliver",
  auto_distill_experience_mode: "off",
  max_active_sessions: 10,
  default_agent_task_limit: 3,
  interruption_recovery_mode: "smart_auto",
  workflow_execution_defaults: {
    harness: "",
    model: "",
    reasoning_effort: "",
  },
  acp_agents: [],
  provider_configs: {},
};

export const INITIAL_CLOUD_AUTH: CloudAuthState = {
  mode: "local_only",
  server_url: "",
  user: null,
  session_id: "",
  access_expires_at: 0,
  refresh_expires_at: 0,
};
