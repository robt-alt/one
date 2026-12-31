pub mod manifest;
pub mod mcp_stdio;
pub mod mcp_tools;
pub mod service;
pub mod store;

#[cfg(test)]
mod tests;

pub use manifest::{
    validate_manifest, LocalMcpRuntimeSpec, PluginCapability, PluginCapabilityKind,
    PluginContributes, PluginGrantPolicy, PluginManifest, PluginSkillEntry,
};
pub use mcp_tools::PluginPlatformToolGroup;
pub use service::{DiscoveredCapability, ImportLocalMcpInput, InstalledPluginView, PluginService};
pub use store::{apply_p1_plugin_schema, AgentPluginGrantRow, PluginRecord, SpacePluginRow};
