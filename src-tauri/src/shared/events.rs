use serde::Serialize;
use serde_json::{Map, Value};

use crate::domain::{
    activity::ExecutionStep,
    agent::Agent,
    cloud_auth::CloudAuthState,
    local_runtime::DownloadTaskState,
    maintenance::MaintenanceRunState,
    message::Message,
    project_doc::{ProjectDoc, ProjectDocProposal},
    provider::ProviderInstallState,
    remote::{RemoteEdgeWorkerStatus, RemoteNodeInfo, RemoteTunnelStatus},
    room::Room,
    room_doc::RoomDoc,
    runtime_interaction::RuntimeInteractionRequest,
    settings::AppSettings,
    space::{Space, SpaceSummary},
    updater::AppUpdateState,
    work::WorkOrder,
    workspace::Workspace,
};

/// Single strongly-typed domain event envelope pushed from Rust core to the desktop UI.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum DomainEvent {
    #[serde(rename = "agents_changed")]
    AgentsChanged { agents: Vec<Agent> },

    #[serde(rename = "rooms_changed")]
    RoomsChanged { rooms: Vec<Room> },

    #[serde(rename = "room_updated")]
    RoomUpdated { room: Room },

    #[serde(rename = "room_read")]
    RoomRead {
        room_id: String,
        last_read_msg_id: i64,
        unread_count: i64,
    },

    #[serde(rename = "room_memory_changed")]
    RoomMemoryChanged { room_id: String },

    #[serde(rename = "message_created")]
    MessageCreated { message: Message },

    #[serde(rename = "message_updated")]
    MessageUpdated { message: Message },

    #[serde(rename = "agent_status")]
    AgentStatus {
        room_id: String,
        agent_id: String,
        agent_name: String,
        avatar_emoji: String,
        avatar_color: String,
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_id: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_msg_id: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hop: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replace_msg_id: Option<i64>,
        #[serde(skip_serializing_if = "String::is_empty")]
        triggered_by_name: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        session_id: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        error: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        status_code: String,
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        status_params: Map<String, Value>,
    },

    #[serde(rename = "agent_stream")]
    AgentStream {
        room_id: String,
        agent_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_id: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hop: Option<i32>,
        text: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        thinking: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        activity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step_update: Option<ExecutionStep>,
    },

    #[serde(rename = "admin_status")]
    AdminStatus {
        room_id: String,
        trace_id: i64,
        hop: i32,
        status: String,
        agent_name: String,
        avatar_emoji: String,
        avatar_color: String,
    },

    #[serde(rename = "memories_changed")]
    MemoriesChanged {},

    #[serde(rename = "skills_changed")]
    SkillsChanged {},

    #[serde(rename = "settings_changed")]
    SettingsChanged { settings: AppSettings },

    #[serde(rename = "spaces_changed")]
    SpacesChanged {
        spaces: Vec<Space>,
        space_summaries: Vec<SpaceSummary>,
    },

    #[serde(rename = "workspaces_changed")]
    WorkspacesChanged { workspaces: Vec<Workspace> },

    #[serde(rename = "project_docs_changed")]
    ProjectDocsChanged { docs: Vec<ProjectDoc> },

    #[serde(rename = "project_doc_proposals_changed")]
    ProjectDocProposalsChanged { proposals: Vec<ProjectDocProposal> },

    #[serde(rename = "room_docs_changed")]
    RoomDocsChanged {
        room_id: String,
        docs: Vec<RoomDoc>,
    },

    #[serde(rename = "local_runtime_progress")]
    LocalRuntimeProgress { download: DownloadTaskState },

    #[serde(rename = "provider_install_progress")]
    ProviderInstallProgress { state: ProviderInstallState },

    #[serde(rename = "maintenance_progress")]
    MaintenanceProgress { state: MaintenanceRunState },

    #[serde(rename = "app_update_progress")]
    AppUpdateProgress { state: AppUpdateState },

    #[serde(rename = "work_orders_changed")]
    WorkOrdersChanged { orders: Vec<WorkOrder> },

    #[serde(rename = "work_order_updated")]
    WorkOrderUpdated { order: WorkOrder },

    #[serde(rename = "work_unit_progress")]
    WorkUnitProgress {
        order_id: String,
        unit_id: String,
        status: String,
        activity: String,
        stream_text: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        thinking_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step_update: Option<ExecutionStep>,
    },

    #[serde(rename = "runtime_interaction_opened")]
    RuntimeInteractionOpened {
        interaction: RuntimeInteractionRequest,
    },

    #[serde(rename = "runtime_interaction_resolved")]
    RuntimeInteractionResolved {
        request_id: String,
        decision: String,
    },

    #[serde(rename = "remote_tunnel_status")]
    RemoteTunnelStatus { status: RemoteTunnelStatus },

    #[serde(rename = "remote_nodes_changed")]
    RemoteNodesChanged { nodes: Vec<RemoteNodeInfo> },

    #[serde(rename = "remote_edge_status")]
    RemoteEdgeStatusChanged { status: RemoteEdgeWorkerStatus },

    #[serde(rename = "cloud_auth_changed")]
    CloudAuthChanged { auth: CloudAuthState },
}

pub trait EventBus: Send + Sync {
    fn emit(&self, event: DomainEvent);
}
