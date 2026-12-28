import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AppInstalledCard } from "@/features/apps/AppInstalledCard";
import { AppsMarketplaceView } from "@/features/apps/AppsMarketplaceView";
import { AppsSideNav } from "@/features/apps/AppsSideNav";
import {
  BUILTIN_INSTALLED_PLUGINS,
  DETECTED_LOCAL_TOOLS,
  resolveSkillGlyph,
} from "@/features/apps/catalog";
import { ipc } from "@/shared/api/ipcClient";
import type { Skill } from "@/shared/types/domain";
import { AppBrandIcon } from "@/shared/ui/AppBrandIcon";
import { SearchIcon, ShieldCheckIcon, SidebarToggleIcon } from "@/shared/ui/Icons";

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
  const mode = useAppStore((s) => s.appsMode);
  const setMode = useAppStore((s) => s.setAppsMode);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [activeTab, setActiveTab] = useState<InstalledFilterTab>("all");
  const [query, setQuery] = useState("");
  const [busySkillId, setBusySkillId] = useState<string | null>(null);
  const isSidebarPinned = pinnedFlyoutTabs.includes("apps");

  const totalInstalled = BUILTIN_INSTALLED_PLUGINS.length + skills.length;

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

  const hasCards = filteredPlugins.length > 0 || filteredSkills.length > 0;

  return (
    <div className="apps-shell">
      {isSidebarPinned && (
        <aside className="apps-mkt-sidebar">
          <div className="apps-mkt-sidebar-head" data-tauri-drag-region>
            <h2>{t("apps:title")}</h2>
            <button
              type="button"
              className="side-header-pin-btn"
              title={t("common:shell.collapseSidebar")}
              aria-label={t("common:shell.collapseSidebar")}
              onClick={() => toggleFlyoutPinned("apps")}
            >
              <SidebarToggleIcon size={14} />
            </button>
          </div>
          <AppsSideNav />
          <footer className="apps-mkt-sidebar-foot">{t("apps:marketplace.footerHint")}</footer>
        </aside>
      )}

      {mode === "marketplace" ? (
        <AppsMarketplaceView
          installedCount={totalInstalled}
          onBackToInstalled={() => setMode("installed")}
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
            {t("apps:tabs.plugins", { count: BUILTIN_INSTALLED_PLUGINS.length })}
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
    </div>
      )}
    </div>
  );
};
