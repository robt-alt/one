use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::infra::sqlite::{vault_repo::VaultRepo, Database};
use crate::plugins::manifest::{
    validate_manifest, LocalMcpRuntimeSpec, PluginCapability, PluginCapabilityKind,
    PluginContributes, PluginGrantPolicy, PluginManifest,
};
use crate::plugins::mcp_stdio::{call_local_mcp_tool, probe_local_mcp_tools};
use crate::plugins::store::{
    self, AgentPluginGrantRow, PluginRecord, SpacePluginRow,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledPluginView {
    pub plugin_id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub source_kind: String,
    pub source_ref: String,
    pub status: String,
    pub space_id: String,
    pub enabled: bool,
    pub config_json: String,
    pub connection_status: String,
    pub has_mcp_runtime: bool,
    pub mcp_command: Option<String>,
    pub capabilities: Vec<PluginCapability>,
    pub skill_count: usize,
    pub grant_count: usize,
    pub installed_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportLocalMcpInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub plugin_id: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub source_ref: Option<String>,
    /// Optional manually supplied capabilities (used when `probe_tools` is false or as fallback).
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    /// When true, probes the local stdio MCP process via `tools/list` on import.
    #[serde(default)]
    pub probe_tools: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredCapability {
    pub capability_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub name: String,
    pub kind: PluginCapabilityKind,
    pub description: String,
    pub risk_level: String,
    pub input_schema: Value,
    pub source: String,
}

#[derive(Clone)]
pub struct PluginService {
    db: Database,
}

impl PluginService {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn resolve_space_id(&self, explicit: Option<&str>) -> AppResult<String> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(raw.to_string());
        }
        self.db
            .read_snapshot(|conn| Ok(Database::active_space_id_in_tx(conn)))
    }

    /// List all globally installed plugins projected through `space_id`'s enablement & grants (D84).
    pub fn list_plugins_for_space(
        &self,
        space_id: Option<&str>,
    ) -> AppResult<Vec<InstalledPluginView>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, &resolved_space)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, &resolved_space, None)?;

            let space_map: HashMap<String, SpacePluginRow> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id.clone(), r))
                .collect();
            let mut grant_counts: HashMap<String, usize> = HashMap::new();
            for g in grants {
                if g.policy != PluginGrantPolicy::Disabled {
                    *grant_counts.entry(g.plugin_id).or_default() += 1;
                }
            }

            Ok(plugins
                .into_iter()
                .map(|rec| {
                    let sp = space_map.get(&rec.plugin_id);
                    let gcount = grant_counts.get(&rec.plugin_id).copied().unwrap_or(0);
                    build_view(rec, &resolved_space, sp, gcount)
                })
                .collect())
        })
    }

    /// Install or idempotently import a local stdio MCP plugin globally, and enable it in the target space.
    pub fn import_local_mcp_plugin(
        &self,
        input: ImportLocalMcpInput,
    ) -> AppResult<InstalledPluginView> {
        let resolved_space = self.resolve_space_id(input.space_id.as_deref())?;
        let runtime = LocalMcpRuntimeSpec {
            transport: "stdio".to_string(),
            command: input.command.trim().to_string(),
            args: input.args.clone(),
            env: input.env.clone(),
            cwd: input.cwd.clone(),
            timeout_secs: input.timeout_secs,
        };

        let mut capabilities = input.capabilities.clone();
        if input.probe_tools {
            match probe_local_mcp_tools(input.plugin_id.trim(), &runtime) {
                Ok(probed) if !probed.is_empty() => {
                    capabilities = probed;
                }
                Ok(_) => {}
                Err(err) => {
                    if capabilities.is_empty() {
                        return Err(err);
                    }
                }
            }
        }

        let manifest = PluginManifest {
            manifest_version: 1,
            id: input.plugin_id.trim().to_string(),
            version: input
                .version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("1.0.0")
                .to_string(),
            name: input.name.trim().to_string(),
            description: input.description.trim().to_string(),
            contributes: PluginContributes {
                skills: Vec::new(),
                mcp_runtime: Some(runtime.clone()),
                workflows: Vec::new(),
            },
            capabilities,
        };
        validate_manifest(&manifest)?;

        let source_ref = input
            .source_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if runtime.args.is_empty() {
                    runtime.command.clone()
                } else {
                    format!("{} {}", runtime.command, runtime.args.join(" "))
                }
            });

        let now = now_epoch();
        self.db.write_tx(|tx| {
            let rec = store::upsert_plugin_idempotent_in_tx(
                tx,
                &manifest,
                "local_mcp",
                &source_ref,
                now,
            )?;
            let sp = store::set_space_plugin_in_tx(
                tx,
                &resolved_space,
                &rec.plugin_id,
                true,
                Some("{}"),
                Some("ready"),
                now,
            )?;
            Ok(build_view(rec, &resolved_space, Some(&sp), 0))
        })
    }

    /// Install or idempotently import a generic validated `PluginManifest` (e.g. local Skill package or hybrid plugin).
    pub fn install_manifest_plugin(
        &self,
        space_id: Option<&str>,
        manifest: PluginManifest,
        source_kind: &str,
        source_ref: &str,
        enable_in_space: bool,
    ) -> AppResult<InstalledPluginView> {
        validate_manifest(&manifest)?;
        let resolved_space = self.resolve_space_id(space_id)?;
        let now = now_epoch();
        self.db.write_tx(|tx| {
            let rec = store::upsert_plugin_idempotent_in_tx(
                tx,
                &manifest,
                source_kind,
                source_ref,
                now,
            )?;
            let sp = if enable_in_space {
                Some(store::set_space_plugin_in_tx(
                    tx,
                    &resolved_space,
                    &rec.plugin_id,
                    true,
                    Some("{}"),
                    Some("ready"),
                    now,
                )?)
            } else {
                store::get_space_plugin_in_tx(tx, &resolved_space, &rec.plugin_id)?
            };
            Ok(build_view(rec, &resolved_space, sp.as_ref(), 0))
        })
    }

    /// Enable or disable a plugin strictly inside `space_id` without affecting other spaces (D84).
    pub fn set_space_plugin_enabled(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
        enabled: bool,
        config_json: Option<&str>,
    ) -> AppResult<InstalledPluginView> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let now = now_epoch();
        self.db.write_tx(|tx| {
            let sp = store::set_space_plugin_in_tx(
                tx,
                &resolved_space,
                plugin_id,
                enabled,
                config_json,
                None,
                now,
            )?;
            let rec = store::get_plugin_in_tx(tx, plugin_id)?
                .ok_or_else(|| AppError::not_found(format!("Plugin `{plugin_id}` not found")))?;
            let grants = store::list_agent_plugin_grants_in_tx(tx, &resolved_space, None)?;
            let gcount = grants
                .into_iter()
                .filter(|g| g.plugin_id == plugin_id && g.policy != PluginGrantPolicy::Disabled)
                .count();
            Ok(build_view(rec, &resolved_space, Some(&sp), gcount))
        })
    }

    /// Set a space-scoped Agent whole-package plugin grant policy (D15 / D17 / D84).
    pub fn set_agent_plugin_grant(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
        plugin_id: &str,
        policy_raw: &str,
    ) -> AppResult<AgentPluginGrantRow> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let policy = PluginGrantPolicy::parse(policy_raw)?;
        let now = now_epoch();
        self.db.write_tx(|tx| {
            store::set_agent_plugin_grant_in_tx(tx, &resolved_space, agent_id, plugin_id, policy, now)
        })
    }

    pub fn list_agent_plugin_grants(
        &self,
        space_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> AppResult<Vec<AgentPluginGrantRow>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::list_agent_plugin_grants_in_tx(conn, &resolved_space, agent_id))
    }

    pub fn uninstall_plugin(&self, plugin_id: &str) -> AppResult<bool> {
        self.db
            .write_tx(|tx| store::delete_plugin_in_tx(tx, plugin_id))
    }

    /// Discover all capabilities authorized for `(space_id, agent_id)` (D15/D17/D23/D84),
    /// combining enabled `one_plugins` AND enabled legacy `skills` rows!
    pub fn discover_authorized_capabilities(
        &self,
        space_id: &str,
        agent_id: &str,
        query: Option<&str>,
    ) -> AppResult<Vec<DiscoveredCapability>> {
        let q = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());

        let mut out = self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, Some(agent_id))?;

            let enabled_set: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();
            let grant_map: HashMap<String, PluginGrantPolicy> = grants
                .into_iter()
                .map(|g| (g.plugin_id, g.policy))
                .collect();

            let mut list = Vec::new();
            for rec in plugins {
                if !enabled_set.get(&rec.plugin_id).copied().unwrap_or(false) {
                    continue;
                }
                let policy = grant_map
                    .get(&rec.plugin_id)
                    .copied()
                    .unwrap_or(PluginGrantPolicy::Smart);
                if !policy.allows_agent_discovery() {
                    continue;
                }

                for sk in &rec.manifest.contributes.skills {
                    list.push(DiscoveredCapability {
                        capability_id: format!("{}:skill:{}", rec.plugin_id, sk.id),
                        plugin_id: rec.plugin_id.clone(),
                        plugin_name: rec.name.clone(),
                        name: sk.name.clone(),
                        kind: PluginCapabilityKind::Skill,
                        description: sk.description.clone(),
                        risk_level: "read_only".to_string(),
                        input_schema: json!({"type": "object", "properties": {}}),
                        source: "plugin".to_string(),
                    });
                }

                for cap in &rec.manifest.capabilities {
                    list.push(DiscoveredCapability {
                        capability_id: cap.id.clone(),
                        plugin_id: rec.plugin_id.clone(),
                        plugin_name: rec.name.clone(),
                        name: cap.name.clone(),
                        kind: cap.kind,
                        description: cap.description.clone(),
                        risk_level: cap.risk_level.clone(),
                        input_schema: cap.input_schema.clone(),
                        source: "plugin".to_string(),
                    });
                }
            }
            Ok(list)
        })?;

        // Project enabled One Vault Skills so all Harnesses share the same Skill pool seamlessly
        if let Ok(vault_skills) = VaultRepo::new(self.db.clone()).list_skills(true) {
            for sk in vault_skills {
                out.push(DiscoveredCapability {
                    capability_id: format!("vault_skill:{}", sk.id),
                    plugin_id: "builtin:vault_skills".to_string(),
                    plugin_name: "One Skills".to_string(),
                    name: sk.name,
                    kind: PluginCapabilityKind::Skill,
                    description: sk.description,
                    risk_level: "read_only".to_string(),
                    input_schema: json!({"type": "object", "properties": {}}),
                    source: "vault_skill".to_string(),
                });
            }
        }

        if let Some(needle) = q {
            out.retain(|cap| {
                cap.capability_id.to_ascii_lowercase().contains(&needle)
                    || cap.name.to_ascii_lowercase().contains(&needle)
                    || cap.description.to_ascii_lowercase().contains(&needle)
                    || cap.plugin_name.to_ascii_lowercase().contains(&needle)
            });
        }

        Ok(out)
    }

    /// Load full Skill instructions by capability ID, skill ID, or skill name (respecting space + agent authorization).
    pub fn load_skill_instructions(
        &self,
        space_id: &str,
        agent_id: &str,
        skill_ref: &str,
    ) -> AppResult<String> {
        let wanted = skill_ref.trim();
        if wanted.is_empty() {
            return Err(AppError::validation("skill_ref cannot be empty"));
        }

        // 1. Check space-enabled + agent-authorized plugins
        let plugin_match = self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, Some(agent_id))?;

            let enabled_set: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();
            let grant_map: HashMap<String, PluginGrantPolicy> = grants
                .into_iter()
                .map(|g| (g.plugin_id, g.policy))
                .collect();

            for rec in plugins {
                if !enabled_set.get(&rec.plugin_id).copied().unwrap_or(false) {
                    continue;
                }
                let policy = grant_map
                    .get(&rec.plugin_id)
                    .copied()
                    .unwrap_or(PluginGrantPolicy::Smart);
                if !policy.allows_agent_discovery() {
                    continue;
                }
                for sk in &rec.manifest.contributes.skills {
                    let full_id = format!("{}:skill:{}", rec.plugin_id, sk.id);
                    if wanted == full_id
                        || wanted == sk.id
                        || wanted.eq_ignore_ascii_case(&sk.name)
                    {
                        return Ok(Some(format!(
                            "# Skill: {}\n(Plugin: {})\n\n{}",
                            sk.name, rec.name, sk.instructions
                        )));
                    }
                }
            }
            Ok(None)
        })?;

        if let Some(found) = plugin_match {
            return Ok(found);
        }

        // 2. Fallback to enabled One Vault Skills
        if let Ok(vault_skills) = VaultRepo::new(self.db.clone()).list_skills(true) {
            let bare_id = wanted.strip_prefix("vault_skill:").unwrap_or(wanted);
            if let Some(sk) = vault_skills
                .into_iter()
                .find(|s| s.id == bare_id || s.name.eq_ignore_ascii_case(wanted))
            {
                return Ok(format!("# Skill: {}\n\n{}", sk.name, sk.instructions));
            }
        }

        Err(AppError::not_found(format!(
            "Authorized skill `{wanted}` not found in space `{space_id}`"
        )))
    }

    /// Invoke an authorized capability (`McpTool` or `Skill`) within `space_id` for `agent_id`.
    /// Enforces space-scoped enablement and Agent policy before spawning any local MCP process!
    pub fn invoke_capability(
        &self,
        space_id: &str,
        agent_id: &str,
        capability_id: &str,
        arguments: Value,
    ) -> AppResult<String> {
        let cap_ref = capability_id.trim();
        if cap_ref.is_empty() {
            return Err(AppError::validation("capability_id cannot be empty"));
        }

        // Check if it is a Skill capability
        if cap_ref.starts_with("vault_skill:") || cap_ref.contains(":skill:") {
            return self.load_skill_instructions(space_id, agent_id, cap_ref);
        }

        // Resolve matching plugin + capability under space & agent authorization
        let resolved = self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, Some(agent_id))?;

            let enabled_set: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();
            let grant_map: HashMap<String, PluginGrantPolicy> = grants
                .into_iter()
                .map(|g| (g.plugin_id, g.policy))
                .collect();

            for rec in plugins {
                let Some(cap) = rec
                    .manifest
                    .capabilities
                    .iter()
                    .find(|c| c.id == cap_ref || format!("{}:{}", rec.plugin_id, c.name) == cap_ref)
                else {
                    continue;
                };

                if !enabled_set.get(&rec.plugin_id).copied().unwrap_or(false) {
                    return Err(AppError::with_detail(
                        "plugin.disabled_in_space",
                        format!(
                            "Plugin `{}` is not enabled in space `{space_id}`",
                            rec.plugin_id
                        ),
                    ));
                }
                let policy = grant_map
                    .get(&rec.plugin_id)
                    .copied()
                    .unwrap_or(PluginGrantPolicy::Smart);
                if !policy.allows_agent_discovery() {
                    return Err(AppError::with_detail(
                        "plugin.agent_unauthorized",
                        format!(
                            "Agent `{agent_id}` is not authorized to invoke plugin `{}` in space `{space_id}`",
                            rec.plugin_id
                        ),
                    ));
                }

                return Ok(Some((rec.clone(), cap.clone())));
            }
            Ok(None)
        })?;

        let Some((rec, cap)) = resolved else {
            return Err(AppError::not_found(format!(
                "Capability `{cap_ref}` not found in installed plugins"
            )));
        };

        match cap.kind {
            PluginCapabilityKind::Skill => self.load_skill_instructions(space_id, agent_id, &cap.name),
            PluginCapabilityKind::McpTool => {
                let runtime = rec.manifest.contributes.mcp_runtime.ok_or_else(|| {
                    AppError::with_detail(
                        "plugin.missing_mcp_runtime",
                        format!("Plugin `{}` has no configured local MCP runtime", rec.plugin_id),
                    )
                })?;
                call_local_mcp_tool(&runtime, &cap.name, arguments)
            }
        }
    }
}

fn build_view(
    rec: PluginRecord,
    space_id: &str,
    space_row: Option<&SpacePluginRow>,
    grant_count: usize,
) -> InstalledPluginView {
    let enabled = space_row.map(|s| s.enabled).unwrap_or(false);
    let config_json = space_row
        .map(|s| s.config_json.clone())
        .unwrap_or_else(|| "{}".to_string());
    let connection_status = space_row
        .map(|s| s.connection_status.clone())
        .unwrap_or_else(|| "ready".to_string());
    let mcp_command = rec
        .manifest
        .contributes
        .mcp_runtime
        .as_ref()
        .map(|rt| {
            if rt.args.is_empty() {
                rt.command.clone()
            } else {
                format!("{} {}", rt.command, rt.args.join(" "))
            }
        });
    let skill_count = rec.manifest.contributes.skills.len();
    InstalledPluginView {
        plugin_id: rec.plugin_id,
        version: rec.version,
        name: rec.name,
        description: rec.description,
        source_kind: rec.source_kind,
        source_ref: rec.source_ref,
        status: rec.status,
        space_id: space_id.to_string(),
        enabled,
        config_json,
        connection_status,
        has_mcp_runtime: rec.manifest.contributes.mcp_runtime.is_some(),
        mcp_command,
        capabilities: rec.manifest.capabilities,
        skill_count,
        grant_count,
        installed_at: rec.installed_at,
        updated_at: space_row.map(|s| s.updated_at).unwrap_or(rec.updated_at),
    }
}
