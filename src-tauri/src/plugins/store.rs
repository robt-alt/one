use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::plugins::manifest::{normalize_categories, PluginGrantPolicy, PluginManifest};
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

const STEP_P1_PLUGINS: &str = "p1_plugins_v1";
const STEP_P1_PLUGIN_DISCOVERY: &str = "p1_plugin_discovery_v1";
const STEP_P2_PLUGIN_REVOCATION: &str = "p2_plugin_revocation_v1";

/// Agent capability discovery scope mode (`D08` / `A17`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentDiscoveryMode {
    AutoDiscover,
    Categories,
    Plugins,
}

impl Default for AgentDiscoveryMode {
    fn default() -> Self {
        Self::AutoDiscover
    }
}

impl AgentDiscoveryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoDiscover => "auto_discover",
            Self::Categories => "categories",
            Self::Plugins => "plugins",
        }
    }

    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto_discover" | "auto" => Ok(Self::AutoDiscover),
            "categories" => Ok(Self::Categories),
            "plugins" => Ok(Self::Plugins),
            other => Err(AppError::validation(format!(
                "Invalid agent discovery mode `{other}`; expected auto_discover|categories|plugins"
            ))),
        }
    }
}

/// Space-scoped per-Agent plugin discovery & execution boundary (`D08` / `A17`).
/// - Newly created personal Agents default to `AutoDiscover` (no manual plugin ticking required).
/// - `blocked_ids` strictly overrides `preferred_ids` and `allowed_*` everywhere (discovery,
///   fallback catalog query, Skill loading, and MCP tool invocation).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDiscoveryScope {
    pub space_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub mode: AgentDiscoveryMode,
    #[serde(default)]
    pub allowed_categories: Vec<String>,
    #[serde(default)]
    pub allowed_plugins: Vec<String>,
    #[serde(default)]
    pub preferred_ids: Vec<String>,
    #[serde(default)]
    pub blocked_ids: Vec<String>,
    #[serde(default)]
    pub updated_at: f64,
}

impl AgentDiscoveryScope {
    pub fn default_for(space_id: &str, agent_id: &str) -> Self {
        Self {
            space_id: space_id.to_string(),
            agent_id: agent_id.to_string(),
            mode: AgentDiscoveryMode::AutoDiscover,
            allowed_categories: Vec::new(),
            allowed_plugins: Vec::new(),
            preferred_ids: Vec::new(),
            blocked_ids: Vec::new(),
            updated_at: 0.0,
        }
    }

    /// True if either `plugin_id` or `capability_id` is explicitly blocked.
    /// Blocked ALWAYS beats `preferred_ids` (`A17`).
    pub fn is_blocked(&self, plugin_id: &str, capability_id: &str) -> bool {
        self.blocked_ids
            .iter()
            .any(|b| b == plugin_id || b == capability_id)
    }

    /// True if `plugin_id` or `capability_id` is preferred AND not blocked.
    pub fn is_preferred(&self, plugin_id: &str, capability_id: &str) -> bool {
        if self.is_blocked(plugin_id, capability_id) {
            return false;
        }
        self.preferred_ids
            .iter()
            .any(|p| p == plugin_id || p == capability_id)
    }

    /// Authoritative boundary gate enforced across discovery, fallback lookup, Skill load, and invoke.
    pub fn allows(
        &self,
        plugin_id: &str,
        capability_id: &str,
        categories: &[String],
    ) -> bool {
        if self.is_blocked(plugin_id, capability_id) {
            return false;
        }
        match self.mode {
            AgentDiscoveryMode::AutoDiscover => true,
            AgentDiscoveryMode::Plugins => self
                .allowed_plugins
                .iter()
                .any(|p| p == plugin_id || p == capability_id),
            AgentDiscoveryMode::Categories => {
                if self.allowed_categories.iter().any(|c| c == "*") {
                    return true;
                }
                let allowed = normalize_categories(&self.allowed_categories);
                let item_cats = normalize_categories(categories);
                item_cats.iter().any(|c| allowed.contains(c))
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetAgentDiscoveryScopeInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub agent_id: String,
    pub mode: String,
    #[serde(default)]
    pub allowed_categories: Vec<String>,
    #[serde(default)]
    pub allowed_plugins: Vec<String>,
    #[serde(default)]
    pub preferred_ids: Vec<String>,
    #[serde(default)]
    pub blocked_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRecord {
    pub plugin_id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub source_kind: String,
    pub source_ref: String,
    pub manifest: PluginManifest,
    pub status: String,
    pub installed_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpacePluginRow {
    pub space_id: String,
    pub plugin_id: String,
    pub enabled: bool,
    pub config_json: String,
    pub connection_status: String,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentPluginGrantRow {
    pub space_id: String,
    pub agent_id: String,
    pub plugin_id: String,
    pub policy: PluginGrantPolicy,
    pub updated_at: f64,
}

/// Apply idempotent P1 Plugin tables (`one_plugins`, `one_space_plugins`, `one_agent_plugin_grants`).
/// Follows D84: global installation + strictly space-scoped enablement/connection & Agent grants.
pub fn apply_p1_plugin_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P1_PLUGINS],
        |row| row.get(0),
    )?;
    if done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_plugins (
                plugin_id TEXT PRIMARY KEY NOT NULL,
                version TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                source_kind TEXT NOT NULL,
                source_ref TEXT NOT NULL DEFAULT '',
                manifest_json TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'installed',
                installed_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS one_space_plugins (
                space_id TEXT NOT NULL,
                plugin_id TEXT NOT NULL REFERENCES one_plugins(plugin_id) ON DELETE CASCADE,
                enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
                config_json TEXT NOT NULL DEFAULT '{}',
                connection_status TEXT NOT NULL DEFAULT 'ready',
                updated_at REAL NOT NULL,
                PRIMARY KEY(space_id, plugin_id)
            );
            CREATE INDEX IF NOT EXISTS idx_one_space_plugins_space
                ON one_space_plugins(space_id, enabled);

            CREATE TABLE IF NOT EXISTS one_agent_plugin_grants (
                space_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                plugin_id TEXT NOT NULL REFERENCES one_plugins(plugin_id) ON DELETE CASCADE,
                policy TEXT NOT NULL DEFAULT 'smart'
                    CHECK(policy IN ('always','smart','manual','workflow_only','disabled')),
                updated_at REAL NOT NULL,
                PRIMARY KEY(space_id, agent_id, plugin_id)
            );
            CREATE INDEX IF NOT EXISTS idx_one_agent_plugin_grants_agent
                ON one_agent_plugin_grants(space_id, agent_id);
            "#,
        )?;

        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P1_PLUGINS,
                now_epoch(),
                r#"{"v":1,"tables":["one_plugins","one_space_plugins","one_agent_plugin_grants"]}"#
            ],
        )?;
    }

    let discovery_done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P1_PLUGIN_DISCOVERY],
        |row| row.get(0),
    )?;
    if discovery_done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_agent_discovery_scopes (
                space_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                mode TEXT NOT NULL DEFAULT 'auto_discover'
                    CHECK(mode IN ('auto_discover','categories','plugins')),
                allowed_categories_json TEXT NOT NULL DEFAULT '[]',
                allowed_plugins_json TEXT NOT NULL DEFAULT '[]',
                preferred_ids_json TEXT NOT NULL DEFAULT '[]',
                blocked_ids_json TEXT NOT NULL DEFAULT '[]',
                updated_at REAL NOT NULL,
                PRIMARY KEY(space_id, agent_id)
            );
            "#,
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P1_PLUGIN_DISCOVERY,
                now_epoch(),
                r#"{"v":1,"tables":["one_agent_discovery_scopes"]}"#
            ],
        )?;
    }

    let rev_done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P2_PLUGIN_REVOCATION],
        |row| row.get(0),
    )?;
    if rev_done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_plugin_grant_revisions (
                space_id TEXT PRIMARY KEY NOT NULL,
                grant_revision INTEGER NOT NULL DEFAULT 1,
                updated_at REAL NOT NULL
            );
            "#,
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P2_PLUGIN_REVOCATION,
                now_epoch(),
                r#"{"v":1,"tables":["one_plugin_grant_revisions"]}"#
            ],
        )?;
    }
    Ok(())
}

/// Read the current monotonic authorization/enablement revision for `space_id` (`A05`).
pub fn get_space_grant_revision_in_tx(tx: &Connection, space_id: &str) -> AppResult<i64> {
    let rev: Option<i64> = tx
        .query_row(
            "SELECT grant_revision FROM one_plugin_grant_revisions WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(rev.unwrap_or(0))
}

/// Atomically increment the monotonic `grant_revision` for `space_id` whenever plugin enablement,
/// config/credentials, Agent grants, or discovery scopes mutate (`A05` / `A273`).
pub fn bump_space_grant_revision_in_tx(
    tx: &Connection,
    space_id: &str,
    now: f64,
) -> AppResult<i64> {
    tx.execute(
        "INSERT INTO one_plugin_grant_revisions (space_id, grant_revision, updated_at)
         VALUES (?1, 1, ?2)
         ON CONFLICT(space_id) DO UPDATE SET
            grant_revision = one_plugin_grant_revisions.grant_revision + 1,
            updated_at = excluded.updated_at",
        params![space_id, now],
    )?;
    get_space_grant_revision_in_tx(tx, space_id)
}

/// Increment `grant_revision` for every space that currently tracks revisions or space plugins
/// (called during global `uninstall_plugin`).
pub fn bump_all_space_grant_revisions_in_tx(tx: &Connection, now: f64) -> AppResult<()> {
    tx.execute(
        "INSERT OR IGNORE INTO one_plugin_grant_revisions (space_id, grant_revision, updated_at)
         SELECT DISTINCT space_id, 0, ?1 FROM one_space_plugins",
        params![now],
    )?;
    tx.execute(
        "UPDATE one_plugin_grant_revisions
         SET grant_revision = grant_revision + 1, updated_at = ?1",
        params![now],
    )?;
    Ok(())
}

pub fn get_plugin_in_tx(
    tx: &Connection,
    plugin_id: &str,
) -> AppResult<Option<PluginRecord>> {
    tx.query_row(
        "SELECT plugin_id, version, name, description, source_kind, source_ref, manifest_json, status, installed_at, updated_at
         FROM one_plugins WHERE plugin_id = ?1",
        params![plugin_id],
        decode_plugin_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn list_plugins_in_tx(tx: &Connection) -> AppResult<Vec<PluginRecord>> {
    let mut stmt = tx.prepare(
        "SELECT plugin_id, version, name, description, source_kind, source_ref, manifest_json, status, installed_at, updated_at
         FROM one_plugins ORDER BY installed_at DESC, plugin_id ASC",
    )?;
    let rows = stmt.query_map([], decode_plugin_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn upsert_plugin_idempotent_in_tx(
    tx: &Connection,
    manifest: &PluginManifest,
    source_kind: &str,
    source_ref: &str,
    now: f64,
) -> AppResult<PluginRecord> {
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|e| AppError::internal(format!("Failed to serialize plugin manifest: {e}")))?;

    if let Some(existing) = get_plugin_in_tx(tx, &manifest.id)? {
        let same_source = existing.source_kind == source_kind && existing.source_ref == source_ref;
        if !same_source {
            return Err(AppError::with_detail(
                "plugin.id_conflict",
                format!(
                    "Plugin `{}` is already installed from `{}` ({}); cannot overwrite from `{}` ({})",
                    manifest.id, existing.source_kind, existing.source_ref, source_kind, source_ref
                ),
            ));
        }
        let existing_json = serde_json::to_string(&existing.manifest).unwrap_or_default();
        if existing.version == manifest.version && existing_json == manifest_json {
            return Ok(existing);
        }
        tx.execute(
            "UPDATE one_plugins
             SET version = ?2, name = ?3, description = ?4, manifest_json = ?5, status = 'installed', updated_at = ?6
             WHERE plugin_id = ?1",
            params![
                manifest.id,
                manifest.version,
                manifest.name,
                manifest.description,
                manifest_json,
                now
            ],
        )?;
        return get_plugin_in_tx(tx, &manifest.id)?
            .ok_or_else(|| AppError::internal("Updated plugin disappeared"));
    }

    tx.execute(
        "INSERT INTO one_plugins (plugin_id, version, name, description, source_kind, source_ref, manifest_json, status, installed_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'installed', ?8, ?8)",
        params![
            manifest.id,
            manifest.version,
            manifest.name,
            manifest.description,
            source_kind,
            source_ref,
            manifest_json,
            now
        ],
    )?;

    get_plugin_in_tx(tx, &manifest.id)?
        .ok_or_else(|| AppError::internal("Inserted plugin disappeared"))
}

pub fn delete_plugin_in_tx(tx: &Connection, plugin_id: &str) -> AppResult<bool> {
    let changed = tx.execute("DELETE FROM one_plugins WHERE plugin_id = ?1", params![plugin_id])?;
    Ok(changed > 0)
}

pub fn get_space_plugin_in_tx(
    tx: &Connection,
    space_id: &str,
    plugin_id: &str,
) -> AppResult<Option<SpacePluginRow>> {
    tx.query_row(
        "SELECT space_id, plugin_id, enabled, config_json, connection_status, updated_at
         FROM one_space_plugins WHERE space_id = ?1 AND plugin_id = ?2",
        params![space_id, plugin_id],
        |row| {
            Ok(SpacePluginRow {
                space_id: row.get(0)?,
                plugin_id: row.get(1)?,
                enabled: row.get::<_, i64>(2)? != 0,
                config_json: row.get(3)?,
                connection_status: row.get(4)?,
                updated_at: row.get(5)?,
            })
        },
    )
    .optional()
    .map_err(AppError::from)
}

pub fn list_space_plugins_in_tx(
    tx: &Connection,
    space_id: &str,
) -> AppResult<Vec<SpacePluginRow>> {
    let mut stmt = tx.prepare(
        "SELECT space_id, plugin_id, enabled, config_json, connection_status, updated_at
         FROM one_space_plugins WHERE space_id = ?1",
    )?;
    let rows = stmt.query_map(params![space_id], |row| {
        Ok(SpacePluginRow {
            space_id: row.get(0)?,
            plugin_id: row.get(1)?,
            enabled: row.get::<_, i64>(2)? != 0,
            config_json: row.get(3)?,
            connection_status: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn set_space_plugin_in_tx(
    tx: &Connection,
    space_id: &str,
    plugin_id: &str,
    enabled: bool,
    config_json: Option<&str>,
    connection_status: Option<&str>,
    now: f64,
) -> AppResult<SpacePluginRow> {
    if get_plugin_in_tx(tx, plugin_id)?.is_none() {
        return Err(AppError::not_found(format!("Plugin `{plugin_id}` not found")));
    }
    let existing = get_space_plugin_in_tx(tx, space_id, plugin_id)?;
    let cfg = config_json
        .map(|s| s.to_string())
        .or_else(|| existing.as_ref().map(|e| e.config_json.clone()))
        .unwrap_or_else(|| "{}".to_string());
    let conn_status = connection_status
        .map(|s| s.to_string())
        .or_else(|| existing.as_ref().map(|e| e.connection_status.clone()))
        .unwrap_or_else(|| "ready".to_string());

    tx.execute(
        "INSERT INTO one_space_plugins (space_id, plugin_id, enabled, config_json, connection_status, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(space_id, plugin_id) DO UPDATE SET
            enabled = excluded.enabled,
            config_json = excluded.config_json,
            connection_status = excluded.connection_status,
            updated_at = excluded.updated_at",
        params![space_id, plugin_id, if enabled { 1 } else { 0 }, cfg, conn_status, now],
    )?;

    get_space_plugin_in_tx(tx, space_id, plugin_id)?
        .ok_or_else(|| AppError::internal("Space plugin row disappeared"))
}

pub fn set_agent_plugin_grant_in_tx(
    tx: &Connection,
    space_id: &str,
    agent_id: &str,
    plugin_id: &str,
    policy: PluginGrantPolicy,
    now: f64,
) -> AppResult<AgentPluginGrantRow> {
    if get_plugin_in_tx(tx, plugin_id)?.is_none() {
        return Err(AppError::not_found(format!("Plugin `{plugin_id}` not found")));
    }
    tx.execute(
        "INSERT INTO one_agent_plugin_grants (space_id, agent_id, plugin_id, policy, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(space_id, agent_id, plugin_id) DO UPDATE SET
            policy = excluded.policy,
            updated_at = excluded.updated_at",
        params![space_id, agent_id, plugin_id, policy.as_str(), now],
    )?;
    Ok(AgentPluginGrantRow {
        space_id: space_id.to_string(),
        agent_id: agent_id.to_string(),
        plugin_id: plugin_id.to_string(),
        policy,
        updated_at: now,
    })
}

pub fn list_agent_plugin_grants_in_tx(
    tx: &Connection,
    space_id: &str,
    agent_id: Option<&str>,
) -> AppResult<Vec<AgentPluginGrantRow>> {
    let mut out = Vec::new();
    if let Some(aid) = agent_id {
        let mut stmt = tx.prepare(
            "SELECT space_id, agent_id, plugin_id, policy, updated_at
             FROM one_agent_plugin_grants WHERE space_id = ?1 AND agent_id = ?2
             ORDER BY plugin_id ASC",
        )?;
        let rows = stmt.query_map(params![space_id, aid], decode_grant_row)?;
        for row in rows {
            out.push(row?);
        }
    } else {
        let mut stmt = tx.prepare(
            "SELECT space_id, agent_id, plugin_id, policy, updated_at
             FROM one_agent_plugin_grants WHERE space_id = ?1
             ORDER BY agent_id ASC, plugin_id ASC",
        )?;
        let rows = stmt.query_map(params![space_id], decode_grant_row)?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

fn decode_plugin_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PluginRecord> {
    let manifest_raw: String = row.get(6)?;
    let manifest: PluginManifest = serde_json::from_str(&manifest_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(PluginRecord {
        plugin_id: row.get(0)?,
        version: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        source_kind: row.get(4)?,
        source_ref: row.get(5)?,
        manifest,
        status: row.get(7)?,
        installed_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn decode_grant_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentPluginGrantRow> {
    let policy_raw: String = row.get(3)?;
    let policy = PluginGrantPolicy::parse(&policy_raw).unwrap_or(PluginGrantPolicy::Smart);
    Ok(AgentPluginGrantRow {
        space_id: row.get(0)?,
        agent_id: row.get(1)?,
        plugin_id: row.get(2)?,
        policy,
        updated_at: row.get(4)?,
    })
}

fn clean_id_list(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub fn get_agent_discovery_scope_in_tx(
    tx: &Connection,
    space_id: &str,
    agent_id: &str,
) -> AppResult<AgentDiscoveryScope> {
    let row = tx
        .query_row(
            "SELECT space_id, agent_id, mode, allowed_categories_json, allowed_plugins_json,
                    preferred_ids_json, blocked_ids_json, updated_at
             FROM one_agent_discovery_scopes
             WHERE space_id = ?1 AND agent_id = ?2",
            params![space_id, agent_id],
            |r| {
                let mode_raw: String = r.get(2)?;
                let cats_raw: String = r.get(3)?;
                let plugins_raw: String = r.get(4)?;
                let pref_raw: String = r.get(5)?;
                let blocked_raw: String = r.get(6)?;
                Ok(AgentDiscoveryScope {
                    space_id: r.get(0)?,
                    agent_id: r.get(1)?,
                    mode: AgentDiscoveryMode::parse(&mode_raw).unwrap_or_default(),
                    allowed_categories: serde_json::from_str(&cats_raw).unwrap_or_default(),
                    allowed_plugins: serde_json::from_str(&plugins_raw).unwrap_or_default(),
                    preferred_ids: serde_json::from_str(&pref_raw).unwrap_or_default(),
                    blocked_ids: serde_json::from_str(&blocked_raw).unwrap_or_default(),
                    updated_at: r.get(7)?,
                })
            },
        )
        .optional()?;
    Ok(row.unwrap_or_else(|| AgentDiscoveryScope::default_for(space_id, agent_id)))
}

#[allow(clippy::too_many_arguments)]
pub fn set_agent_discovery_scope_in_tx(
    tx: &Connection,
    space_id: &str,
    agent_id: &str,
    mode: AgentDiscoveryMode,
    allowed_categories: &[String],
    allowed_plugins: &[String],
    preferred_ids: &[String],
    blocked_ids: &[String],
    now: f64,
) -> AppResult<AgentDiscoveryScope> {
    let clean_agent = agent_id.trim();
    if clean_agent.is_empty() {
        return Err(AppError::validation("agent_id cannot be empty"));
    }
    let norm_cats = normalize_categories(allowed_categories);
    let norm_plugins = clean_id_list(allowed_plugins);
    let norm_pref = clean_id_list(preferred_ids);
    let norm_blocked = clean_id_list(blocked_ids);

    let cats_json = serde_json::to_string(&norm_cats)?;
    let plugins_json = serde_json::to_string(&norm_plugins)?;
    let pref_json = serde_json::to_string(&norm_pref)?;
    let blocked_json = serde_json::to_string(&norm_blocked)?;

    tx.execute(
        "INSERT INTO one_agent_discovery_scopes (
            space_id, agent_id, mode, allowed_categories_json, allowed_plugins_json,
            preferred_ids_json, blocked_ids_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(space_id, agent_id) DO UPDATE SET
            mode = excluded.mode,
            allowed_categories_json = excluded.allowed_categories_json,
            allowed_plugins_json = excluded.allowed_plugins_json,
            preferred_ids_json = excluded.preferred_ids_json,
            blocked_ids_json = excluded.blocked_ids_json,
            updated_at = excluded.updated_at",
        params![
            space_id,
            clean_agent,
            mode.as_str(),
            cats_json,
            plugins_json,
            pref_json,
            blocked_json,
            now
        ],
    )?;

    Ok(AgentDiscoveryScope {
        space_id: space_id.to_string(),
        agent_id: clean_agent.to_string(),
        mode,
        allowed_categories: norm_cats,
        allowed_plugins: norm_plugins,
        preferred_ids: norm_pref,
        blocked_ids: norm_blocked,
        updated_at: now,
    })
}
