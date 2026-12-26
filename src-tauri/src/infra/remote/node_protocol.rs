use serde::{Deserialize, Serialize};

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::room::Room;
use crate::infra::providers::StreamProgress;

/// Complete serializable payload dispatched from Hub to a joined Edge Node (`one-daemon --join`)
/// so the edge computer executes the Agent turn locally using its own CLI/GPU/files/credentials.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteTurnPayload {
    pub job_id: String,
    pub provider: String,
    pub agent: Agent,
    pub room: Room,
    pub prompt: String,
    pub session_id: String,
    pub fork_from_session_id: String,
    pub recent_messages: Vec<Message>,
    pub timeout_secs: u64,
}

/// Wire messages sent from an Edge Node (`one-daemon --join`) to the Hub over `/api/ws/node`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EdgeToHubMessage {
    Register {
        node_id: String,
        node_name: String,
        os: String,
        arch: String,
        version: String,
        providers: Vec<String>,
        default_cwd: String,
    },
    Heartbeat {
        active_jobs: usize,
        #[serde(default)]
        providers: Vec<String>,
    },
    TurnStream {
        job_id: String,
        progress: StreamProgress,
    },
    TurnResult {
        job_id: String,
        result: ProviderTurnResult,
    },
    Ping,
}

/// Wire messages sent from the Hub to a connected Edge Node over `/api/ws/node`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HubToEdgeMessage {
    Registered {
        hub_node_id: String,
        hub_node_name: String,
    },
    RunTurn {
        payload: Box<RemoteTurnPayload>,
    },
    CancelTurn {
        job_id: String,
    },
    Pong,
}
