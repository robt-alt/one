pub mod handoff_tools;
pub mod huddle_tools;
pub mod knowledge_tools;
pub mod profile_tools;
pub mod room_doc_tools;
pub mod workbench_tools;
pub mod workspace_read_tools;

use std::sync::Arc;

use crate::application::mcp_tools::{
    handoff_tools::HandoffToolGroup,
    huddle_tools::HuddleToolGroup,
    knowledge_tools::KnowledgeToolGroup,
    profile_tools::ProfileToolGroup,
    room_doc_tools::RoomDocToolGroup,
    workbench_tools::WorkbenchToolGroup,
    workspace_read_tools::WorkspaceReadToolGroup,
};
use crate::application::work::WorkService;
use crate::infra::mcp::PlatformToolGroup;
use crate::infra::sqlite::Database;
use crate::plugins::{PluginPlatformToolGroup, PluginService};
use crate::shared::events::EventBus;

/// Assemble One's default upper-layer Platform MCP tool groups.
/// To expose a new One capability to downstream CLIs, implement `PlatformToolGroup`
/// in its own SRP module and register it here.
pub fn build_default_platform_tool_groups(
    db: Database,
    events: Arc<dyn EventBus>,
    work: WorkService,
    plugins: PluginService,
) -> Vec<Arc<dyn PlatformToolGroup>> {
    vec![
        Arc::new(ProfileToolGroup::new(db.clone(), events.clone())),
        Arc::new(KnowledgeToolGroup::new(db.clone()).with_events(events.clone())),
        Arc::new(RoomDocToolGroup::new(db.clone(), events)),
        Arc::new(HandoffToolGroup::new(db.clone())),
        Arc::new(HuddleToolGroup::new(db)),
        Arc::new(WorkbenchToolGroup::new(work)),
        Arc::new(WorkspaceReadToolGroup::new()),
        Arc::new(PluginPlatformToolGroup::new(plugins)),
    ]
}
