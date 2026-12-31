import { useCallback, useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AppInstalledCard } from "@/features/apps/AppInstalledCard";
import { AppsMarketplaceView } from "@/features/apps/AppsMarketplaceView";
import { AppsSideNav } from "@/features/apps/AppsSideNav";
import { PluginDetailModal } from "@/features/apps/PluginDetailModal";
import {
  BUILTIN_INSTALLED_PLUGINS,
  DETECTED_LOCAL_TOOLS,
  resolveSkillGlyph,
} from "@/features/apps/catalog";
import { ipc } from "@/shared/api/ipcClient";
import type {
  InstalledPluginView,
  PluginConnectionDiagnostic,
  Skill,
} from "@/shared/types/domain";
import { AppBrandIcon } from "@/shared/ui/AppBrandIcon";
import { SearchIcon, ShieldCheckIcon } from "@/shared/ui/Icons";

type InstalledFilterTab = "all" | "plugins" | "skills";

/**
 * 07 · Apps Hub (`features/apps/`):
 * - Default view (07-A): editorial header, underline tabs (All / Plugins / Skills),
 *   3-column tactile card grid, compact local discovery row, and privacy footnote.
 * - Sub-view (07-C): Marketplace with 248px category sidebar and 1-click Skill installation.
 */
export const AppsHubView: React.FC = () => {
  const { t } = useTranslation(["apps", "common"]);
  const skills = useAppStore((s) => s.skills);
  const agents = useAppStore((s) => s.agents);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const mode = useAppStore((s) => s.appsMode);
  const setMode = useAppStore((s) => s.setAppsMode);
  const sidebarPinned = useAppStore((s) => s.sidebarPinned);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [activeTab, setActiveTab] = useState<InstalledFilterTab>("all");
  const [query, setQuery] = useState("");
  const [busySkillId, setBusySkillId] = useState<string | null>(null);
  const [installedPlugins, setInstalledPlugins] = useState<InstalledPluginView[]>([]);
  const [pluginDiagnostics, setPluginDiagnostics] = useState<
    Record<string, PluginConnectionDiagnostic>
  >({});
  const [reconnectingPluginId, setReconnectingPluginId] = useState<string | null>(null);
  const [busyPluginId, setBusyPluginId] = useState<string | null>(null);
  const [selectedPluginId, setSelectedPluginId] = useState<string | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importPluginId, setImportPluginId] = useState("");
  const [importName, setImportName] = useState("");
  const [importCommand, setImportCommand] = useState("");
  const [importArgs, setImportArgs] = useState("");
  const [importDesc, setImportDesc] = useState("");
  const [importProbe, setImportProbe] = useState(true);
  const [importing, setImporting] = useState(false);
  const isSidebarPinned = sidebarPinned;

  const refreshPlugins = useCallback(async () => {
    try {
      const list = await ipc.listPlugins(activeSpaceId);
      setInstalledPlugins(Array.isArray(list) ? list : []);
    } catch {
      // Standalone web preview without Tauri/Daemon backend
    }
  }, [activeSpaceId]);

  useEffect(() => {
    void refreshPlugins();
  }, [refreshPlugins]);

  const totalPluginCount = BUILTIN_INSTALLED_PLUGINS.length + installedPlugins.length;
  const totalInstalled = totalPluginCount + skills.length;

  const handleToggleInstalledPlugin = async (plugin: InstalledPluginView, next: boolean) => {
    if (busyPluginId) return;
    setBusyPluginId(plugin.plugin_id);
    try {
      const updated = await ipc.setSpacePluginEnabled(plugin.plugin_id, next, {
        spaceId: activeSpaceId,
      });
      setInstalledPlugins((prev) =>
        prev.map((item) => (item.plugin_id === updated.plugin_id ? updated : item))
      );
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyPluginId(null);
    }
  };

  const handleReconnectPlugin = async (plugin: InstalledPluginView) => {
    if (reconnectingPluginId) return;
    setReconnectingPluginId(plugin.plugin_id);
    try {
      const diag = await ipc.reconnectPlugin(plugin.plugin_id, activeSpaceId);
      setPluginDiagnostics((prev) => ({ ...prev, [plugin.plugin_id]: diag }));
      await refreshPlugins();
      if (diag.reachable) {
        toast(`${plugin.name} · ${diag.summary}`);
      } else {
        toast(`${plugin.name} · ${diag.summary}${diag.suggestion ? `（${diag.suggestion}）` : ""}`);
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setReconnectingPluginId(null);
    }
  };

  const handleUninstallPlugin = (plugin: InstalledPluginView) => {
    openModal({
      type: "confirm",
      title: t("common:actions.delete"),
      message: `${plugin.name} (${plugin.plugin_id})`,
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        try {
          const res = await ipc.uninstallPluginSafe(plugin.plugin_id, false);
          if (!res.uninstalled) {
            const blockers = [
              ...res.blockedByDependents,
              ...res.blockedByWorkflows,
              ...res.activeRunIds.map((r) => `运行 ${r}`),
            ];
            toast(`无法卸载：仍被 ${blockers.join("、")} 引用，可先在本空间停用`);
            return;
          }
          setInstalledPlugins((prev) =>
            prev.filter((item) => item.plugin_id !== plugin.plugin_id)
          );
          if (res.preservedSharedDependencies.length > 0) {
            toast(`已卸载 ${plugin.name}（已保留共享依赖：${res.preservedSharedDependencies.join("、")}）`);
          }
        } catch (e) {
          toast((e as Error).message);
        }
      },
    });
  };

  const handleImportLocalMcp = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!importPluginId.trim() || !importName.trim() || !importCommand.trim() || importing) {
      return;
    }
    setImporting(true);
    try {
      const args = importArgs
        .trim()
        .split(/\s+/)
        .filter(Boolean);
      const installed = await ipc.importLocalMcpPlugin({
        space_id: activeSpaceId,
        plugin_id: importPluginId.trim(),
        name: importName.trim(),
        description: importDesc.trim(),
        command: importCommand.trim(),
        args,
        probe_tools: importProbe,
      });
      setInstalledPlugins((prev) => [
        installed,
        ...prev.filter((p) => p.plugin_id !== installed.plugin_id),
      ]);
      setImportOpen(false);
      setImportPluginId("");
      setImportName("");
      setImportCommand("");
      setImportArgs("");
      setImportDesc("");
      toast(`${installed.name} · ${installed.capabilities.length} 工具已接入`);
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setImporting(false);
    }
  };

  const formatSkillAgents = (skill: Skill): string => {
    if (!skill.enabled) return t("apps:card.disabled");
    const bound = agents.filter(
      (a) => a.enabled_skills.length === 0 || a.enabled_skills.includes(skill.id)
    );
    if (bound.length === 0 || bound.length === agents.length) {
      return t("apps:card.allAgents");
    }
    if (bound.length <= 2) {
      return t("apps:card.boundAgents", { names: bound.map((a) => a.name).join("、") });
    }
    return t("apps:card.boundAgentsMore", {
      names: bound
        .slice(0, 2)
        .map((a) => a.name)
        .join("、"),
      count: bound.length,
    });
  };

  const handleToggleSkill = async (skill: Skill, next: boolean) => {
    if (busySkillId) return;
    setBusySkillId(skill.id);
    try {
      await ipc.updateSkill(skill.id, { enabled: next });
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusySkillId(null);
    }
  };

  const handleDeleteSkill = (skill: Skill) => {
    openModal({
      type: "confirm",
      title: t("common:actions.delete"),
      message: `${skill.name}`,
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        try {
          await ipc.deleteSkill(skill.id);
        } catch (e) {
          toast((e as Error).message);
        }
      },
    });
  };

  const filteredPlugins = useMemo(() => {
    if (activeTab === "skills") return [];
    const q = query.trim().toLowerCase();
    return BUILTIN_INSTALLED_PLUGINS.filter((p) => {
      if (!q) return true;
      const name = String(t(`apps:builtinPlugins.${p.nameKey}` as never)).toLowerCase();
      const desc = String(t(`apps:builtinPlugins.${p.descKey}` as never)).toLowerCase();
      return name.includes(q) || desc.includes(q);
    });
  }, [activeTab, query, t]);

  const filteredCustomPlugins = useMemo(() => {
    if (activeTab === "skills") return [];
    const q = query.trim().toLowerCase();
    return installedPlugins.filter((p) => {
      if (!q) return true;
      return (
        p.name.toLowerCase().includes(q) ||
        p.plugin_id.toLowerCase().includes(q) ||
        p.description.toLowerCase().includes(q)
      );
    });
  }, [activeTab, installedPlugins, query]);

  const filteredSkills = useMemo(() => {
    if (activeTab === "plugins") return [];
    const q = query.trim().toLowerCase();
    return skills.filter((s) => {
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.instructions.toLowerCase().includes(q)
      );
    });
  }, [activeTab, query, skills]);

  const selectedPlugin = useMemo(
    () => installedPlugins.find((p) => p.plugin_id === selectedPluginId) ?? null,
    [installedPlugins, selectedPluginId]
  );

  const hasCards =
    filteredPlugins.length > 0 ||
    filteredCustomPlugins.length > 0 ||
    filteredSkills.length > 0;

  return (
    <div className="apps-shell">
      {isSidebarPinned && (
        <aside className="apps-mkt-sidebar">
          <div className="apps-mkt-sidebar-head" data-tauri-drag-region>
            <h2>{t("apps:title")}</h2>
          </div>
          <AppsSideNav />
          <footer className="apps-mkt-sidebar-foot">{t("apps:marketplace.footerHint")}</footer>
        </aside>
      )}

      {mode === "marketplace" ? (
        <AppsMarketplaceView
          installedCount={totalInstalled}
          onBackToInstalled={() => setMode("installed")}
          onPluginsChanged={refreshPlugins}
        />
      ) : (
        <div className="apps-hub-stage one-view-enter">
      <div className="apps-hub-inner">
        <header className="apps-hub-header" data-tauri-drag-region>
          <div className="apps-hub-title-row">
            <h1>{t("apps:title")}</h1>
            <span className="apps-device-meta">
              <span className="apps-status-dot is-ok" aria-hidden="true" />
              {t("apps:deviceStatus", { count: totalInstalled })}
            </span>
          </div>

          <div className="apps-hub-actions">
            <div className="apps-search-box">
              <SearchIcon size={14} className="apps-search-ico" />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("apps:searchPlaceholder")}
              />
            </div>
            <button type="button" className="btn" onClick={() => setImportOpen(true)}>
              导入本地 MCP
            </button>
            <button type="button" className="btn" onClick={() => setMode("marketplace")}>
              {t("apps:marketplaceBtn")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => openModal({ type: "skill", existing: null })}
            >
              {t("apps:addExtensionBtn")}
            </button>
          </div>
        </header>

        <nav className="apps-underline-tabs" aria-label={t("apps:title")}>
          <button
            type="button"
            className={`apps-tab-btn ${activeTab === "all" ? "active" : ""}`}
            onClick={() => setActiveTab("all")}
          >
            {t("apps:tabs.all", { count: totalInstalled })}
          </button>
          <button
            type="button"
            className={`apps-tab-btn ${activeTab === "plugins" ? "active" : ""}`}
            onClick={() => setActiveTab("plugins")}
          >
            {t("apps:tabs.plugins", { count: totalPluginCount })}
          </button>
          <button
            type="button"
            className={`apps-tab-btn ${activeTab === "skills" ? "active" : ""}`}
            onClick={() => setActiveTab("skills")}
          >
            {t("apps:tabs.skills", { count: skills.length })}
          </button>
        </nav>

        {hasCards ? (
          <section className="apps-card-grid">
            {filteredPlugins.map((plugin) => {
              const name = String(t(`apps:builtinPlugins.${plugin.nameKey}` as never));
              const desc = String(t(`apps:builtinPlugins.${plugin.descKey}` as never));
              return (
                <AppInstalledCard
                  key={plugin.id}
                  glyph={plugin.glyph}
                  name={name}
                  kindLabel={t("apps:badges.plugin")}
                  protoLabel={plugin.mcpBacked ? t("apps:badges.mcp") : undefined}
                  description={desc}
                  enabled={plugin.defaultEnabled}
                  statusTone="ok"
                  footerText={t("apps:card.localOnly")}
                  toggleDisabled
                  onToggle={() => undefined}
                  onManage={() => toast(t("apps:detected.connectedToast", { name }))}
                />
              );
            })}

            {filteredCustomPlugins.map((plugin) => {
              const diag = pluginDiagnostics[plugin.plugin_id];
              const isOffline =
                plugin.enabled &&
                plugin.has_mcp_runtime &&
                (plugin.connection_status === "offline" ||
                  plugin.connection_status === "error" ||
                  (diag !== undefined && !diag.reachable));
              const isReconnecting = reconnectingPluginId === plugin.plugin_id;
              const statusTone: "ok" | "muted" | "warn" = !plugin.enabled
                ? "muted"
                : isOffline
                  ? "warn"
                  : "ok";
              const bundleSummary =
                plugin.skill_count > 0 && plugin.capabilities.length > 0
                  ? `${plugin.skill_count} Skill · ${plugin.capabilities.length} 工具`
                  : plugin.skill_count > 0
                    ? `${plugin.skill_count} Skill`
                    : `${plugin.capabilities.length} 项能力`;
              const footerText = !plugin.enabled
                ? `当前空间未启用 · ${bundleSummary}`
                : isOffline
                  ? `服务离线 · ${diag?.summary || "点击一键重连恢复服务"}`
                  : `当前空间已启用 · ${bundleSummary}`;
              return (
                <AppInstalledCard
                  key={plugin.plugin_id}
                  glyph="penpot"
                  name={plugin.name}
                  kindLabel={
                    plugin.skill_count > 0 && plugin.has_mcp_runtime
                      ? "混合包"
                      : t("apps:badges.plugin")
                  }
                  protoLabel={plugin.has_mcp_runtime ? t("apps:badges.mcp") : undefined}
                  description={
                    plugin.description ||
                    plugin.mcp_command ||
                    `${plugin.plugin_id} v${plugin.version}`
                  }
                  enabled={plugin.enabled}
                  statusTone={statusTone}
                  footerText={footerText}
                  toggleDisabled={busyPluginId === plugin.plugin_id}
                  onToggle={(next) => void handleToggleInstalledPlugin(plugin, next)}
                  secondaryActionLabel={
                    plugin.enabled && plugin.has_mcp_runtime
                      ? isReconnecting
                        ? "重连中…"
                        : isOffline
                          ? "一键重连"
                          : "检测连接"
                      : undefined
                  }
                  secondaryActionDisabled={isReconnecting}
                  onSecondaryAction={
                    plugin.enabled && plugin.has_mcp_runtime
                      ? () => void handleReconnectPlugin(plugin)
                      : undefined
                  }
                  onManage={() => setSelectedPluginId(plugin.plugin_id)}
                  onDelete={() => handleUninstallPlugin(plugin)}
                />
              );
            })}

            {filteredSkills.map((skill) => (
              <AppInstalledCard
                key={skill.id}
                glyph={resolveSkillGlyph(skill.id, skill.name)}
                name={skill.name}
                kindLabel={t("apps:badges.skill")}
                description={skill.description || skill.instructions}
                enabled={skill.enabled}
                statusTone={skill.enabled ? "ok" : "muted"}
                footerText={formatSkillAgents(skill)}
                toggleDisabled={busySkillId === skill.id}
                onToggle={(next) => void handleToggleSkill(skill, next)}
                onManage={() => openModal({ type: "skill", existing: skill })}
                onDelete={() => handleDeleteSkill(skill)}
              />
            ))}
          </section>
        ) : (
          <div className="apps-empty-box">
            <h3>{t("apps:empty.title")}</h3>
            <p>{t("apps:empty.desc")}</p>
            <button type="button" className="btn btn-sm" onClick={() => setMode("marketplace")}>
              {t("apps:empty.openMarketplace")}
            </button>
          </div>
        )}

        <section className="apps-detected-section">
          <div className="apps-section-row">
            <div className="apps-section-left">
              <h3>{t("apps:detected.title")}</h3>
              <span>{t("apps:detected.subtitle")}</span>
            </div>
            <button
              type="button"
              className="apps-explore-link"
              onClick={() => setMode("marketplace")}
            >
              {t("apps:detected.exploreMore")}
            </button>
          </div>

          <div className="apps-detected-grid">
            {DETECTED_LOCAL_TOOLS.map((tool) => {
              const name = String(t(`apps:builtinPlugins.${tool.nameKey}` as never));
              const desc = String(t(`apps:builtinPlugins.${tool.descKey}` as never));
              return (
                <div key={tool.id} className="apps-detected-card">
                  <AppBrandIcon kind={tool.glyph} size={40} />
                  <div className="apps-detected-copy">
                    <div className="apps-detected-head">
                      <strong>{name}</strong>
                      <span className="apps-pill-green">{t("apps:badges.detected")}</span>
                    </div>
                    <p>
                      {tool.mcpBacked
                        ? `${t("apps:badges.plugin")} · ${t("apps:badges.mcp")} · ${desc}`
                        : `${t("apps:badges.plugin")} · ${desc}`}
                    </p>
                  </div>
                  <button
                    type="button"
                    className="apps-soft-capsule"
                    onClick={() => setMode("marketplace")}
                  >
                    {t("apps:badges.connect")}
                  </button>
                </div>
              );
            })}
          </div>
        </section>

        <footer className="apps-footnote">
          <ShieldCheckIcon size={14} />
          <span>{t("apps:footnote")}</span>
        </footer>
      </div>

      {selectedPlugin && (
        <PluginDetailModal
          plugin={selectedPlugin}
          spaceId={activeSpaceId}
          agents={agents}
          initialDiagnostic={pluginDiagnostics[selectedPlugin.plugin_id]}
          onClose={() => setSelectedPluginId(null)}
          onPluginMutated={refreshPlugins}
          onDiagnosticUpdated={(pid, diag) =>
            setPluginDiagnostics((prev) => ({ ...prev, [pid]: diag }))
          }
          onToast={toast}
        />
      )}

      {importOpen && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          onClick={() => setImportOpen(false)}
        >
          <form
            className="modal-card"
            style={{ maxWidth: 460, width: "92%" }}
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => void handleImportLocalMcp(e)}
          >
            <div className="modal-head">
              <h3>导入本地 MCP 插件</h3>
              <button
                type="button"
                className="btn-icon"
                onClick={() => setImportOpen(false)}
                aria-label={t("common:actions.close")}
              >
                ×
              </button>
            </div>
            <div className="modal-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <label className="form-field">
                <span>插件 ID（全局唯一，如 local.fs_tools）</span>
                <input
                  type="text"
                  required
                  value={importPluginId}
                  onChange={(e) => setImportPluginId(e.target.value)}
                  placeholder="local.my_mcp"
                />
              </label>
              <label className="form-field">
                <span>插件名称</span>
                <input
                  type="text"
                  required
                  value={importName}
                  onChange={(e) => setImportName(e.target.value)}
                  placeholder="本地数据工具"
                />
              </label>
              <label className="form-field">
                <span>启动命令（stdio MCP）</span>
                <input
                  type="text"
                  required
                  value={importCommand}
                  onChange={(e) => setImportCommand(e.target.value)}
                  placeholder="npx / python3 / node"
                />
              </label>
              <label className="form-field">
                <span>启动参数（空格分隔，可选）</span>
                <input
                  type="text"
                  value={importArgs}
                  onChange={(e) => setImportArgs(e.target.value)}
                  placeholder="-y @modelcontextprotocol/server-filesystem /path"
                />
              </label>
              <label className="form-field">
                <span>简介（可选）</span>
                <input
                  type="text"
                  value={importDesc}
                  onChange={(e) => setImportDesc(e.target.value)}
                  placeholder="跨底座共享的本地 MCP 能力，按空间独立启用"
                />
              </label>
              <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 13 }}>
                <input
                  type="checkbox"
                  checked={importProbe}
                  onChange={(e) => setImportProbe(e.target.checked)}
                />
                <span>导入时自动探测 MCP 工具列表（tools/list）</span>
              </label>
            </div>
            <div className="modal-foot">
              <button type="button" className="btn" onClick={() => setImportOpen(false)}>
                {t("common:actions.cancel")}
              </button>
              <button type="submit" className="btn btn-primary" disabled={importing}>
                {importing ? "导入中..." : "导入并在当前空间启用"}
              </button>
            </div>
          </form>
        </div>
      )}
    </div>
      )}
    </div>
  );
};
