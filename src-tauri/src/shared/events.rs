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

    /// Emitted when an event stream client lagged behind or reconnected out-of-sync and MUST
    /// fetch authoritative snapshots (`WorkSnapshot` + `pending_interactions`) before resuming
    /// incremental event processing (D91 / Slice 2A-2).
    #[serde(rename = "resync_required")]
    ResyncRequired { space_id: String, reason: String },
}

impl DomainEvent {
    /// Return the direct `space_id` embedded on the event payload if self-describing (None for
    /// global events or entity-ID-only events that resolve via DB lookup in `BroadcastEventBus`).
    pub fn direct_space_id(&self) -> Option<&str> {
        match self {
            Self::RoomUpdated { room } if !room.space_id.trim().is_empty() => {
                Some(room.space_id.as_str())
            }
            Self::RoomsChanged { rooms } => rooms
                .first()
                .map(|r| r.space_id.as_str())
                .filter(|s| !s.trim().is_empty()),
            Self::WorkOrderUpdated { order } if !order.space_id.trim().is_empty() => {
                Some(order.space_id.as_str())
            }
            Self::WorkOrdersChanged { orders } => orders
                .first()
                .map(|o| o.space_id.as_str())
                .filter(|s| !s.trim().is_empty()),
            Self::WorkspacesChanged { workspaces } => workspaces
                .first()
                .map(|w| w.space_id.as_str())
                .filter(|s| !s.trim().is_empty()),
            Self::ResyncRequired { space_id, .. } if !space_id.trim().is_empty() => {
                Some(space_id.as_str())
            }
            _ => None,
        }
    }

    /// Return `(entity_kind, entity_id)` for events whose space membership is derived from a
    /// `room_id` or `order_id` (enabling zero-churn per-space WS filtering in `BroadcastEventBus`).
    pub fn entity_space_lookup_key(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::RoomRead { room_id, .. }
            | Self::RoomMemoryChanged { room_id }
            | Self::AgentStatus { room_id, .. }
            | Self::AgentStream { room_id, .. }
            | Self::AdminStatus { room_id, .. }
            | Self::RoomDocsChanged { room_id, .. }
                if !room_id.trim().is_empty() =>
            {
                Some(("room", room_id.as_str()))
            }
            Self::MessageCreated { message } | Self::MessageUpdated { message }
                if !message.room_id.trim().is_empty() =>
            {
                Some(("room", message.room_id.as_str()))
            }
            Self::WorkUnitProgress { order_id, .. } if !order_id.trim().is_empty() => {
                Some(("order", order_id.as_str()))
            }
            Self::RuntimeInteractionOpened { interaction } => {
                if !interaction.order_id.trim().is_empty() {
                    Some(("order", interaction.order_id.as_str()))
                } else if !interaction.room_id.trim().is_empty() {
                    Some(("room", interaction.room_id.as_str()))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

pub trait EventBus: Send + Sync {
    fn emit(&self, event: DomainEvent);
}
