import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ExternalChannelKind,
  ExternalIngestScope,
  ExternalNotifChannel,
  ExternalNotifGroup,
} from "@/shared/types/domain";
import { PlusIcon, SearchIcon, ShieldCheckIcon } from "@/shared/ui/Icons";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import { formatTimestamp } from "@/shared/utils/formatters";

interface ChannelCatalogMeta {
  kind: ExternalChannelKind;
  badge: string;
  color: string;
  bg: string;
  labelKey: string;
  descKey: string;
  tagKey: string;
}

const CHANNEL_CATALOG: ChannelCatalogMeta[] = [
  {
    kind: "feishu",
    badge: "飞",
    color: "#2563eb",
    bg: "#eff6ff",
    labelKey: "contacts:team.notifKinds.feishu",
    descKey: "contacts:team.notifKindDescs.feishu",
    tagKey: "contacts:team.notifCardTagWhitelist",
  },
  {
    kind: "dingtalk",
    badge: "钉",
    color: "#0284c7",
    bg: "#f0f9ff",
    labelKey: "contacts:team.notifKinds.dingtalk",
    descKey: "contacts:team.notifKindDescs.dingtalk",
    tagKey: "contacts:team.notifCardTagWhitelist",
  },
  {
    kind: "wecom",
    badge: "企",
    color: "#15803d",
    bg: "#f0fdf4",
    labelKey: "contacts:team.notifKinds.wecom",
    descKey: "contacts:team.notifKindDescs.wecom",
    tagKey: "contacts:team.notifCardTagWhitelist",
  },
  {
    kind: "slack",
    badge: "S",
    color: "#7c3aed",
    bg: "#f5f3ff",
    labelKey: "contacts:team.notifKinds.slack",
    descKey: "contacts:team.notifKindDescs.slack",
    tagKey: "contacts:team.notifCardTagWhitelist",
  },
  {
    kind: "imap",
    badge: "邮",
    color: "#475569",
    bg: "#f1f5f9",
    labelKey: "contacts:team.notifKinds.imap",
    descKey: "contacts:team.notifKindDescs.imap",
    tagKey: "contacts:team.notifCardTagReadOnly",
  },
  {
    kind: "teams",
    badge: "T",
    color: "#4f46e5",
    bg: "#eef2ff",
    labelKey: "contacts:team.notifKinds.teams",
    descKey: "contacts:team.notifKindDescs.teams",
    tagKey: "contacts:team.notifCardTagWhitelist",
  },
  {
    kind: "webhook",
    badge: "W",
    color: "#0f766e",
    bg: "#f0fdfa",
    labelKey: "contacts:team.notifKinds.webhook",
    descKey: "contacts:team.notifKindDescs.webhook",
    tagKey: "contacts:team.notifCardTagWebhook",
  },
];

type GroupFilterTab = "enabled" | "all" | "muted";

/**
 * 03-I · External Notifications (`外部通知`).
 * Unified Team Hub full-width stage matching `TeamCliAccessView` & `TeamMyAgentsView`:
 * showcases connected channels + whitelisted workgroup management above and a clean
 * 3-column catalog grid of connectable collaboration platforms below.
 */
export const TeamExternalNotifView: React.FC = () => {
  const { t } = useTranslation(["contacts", "common"]);
  const channels = useAppStore((s) => s.externalNotifChannels);
  const workspaces = useAppStore((s) => s.workspaces);
  const saveExternalNotifChannel = useAppStore((s) => s.saveExternalNotifChannel);
  const deleteExternalNotifChannel = useAppStore((s) => s.deleteExternalNotifChannel);
  const toast = useAppStore((s) => s.toast);

  const [selectedChannelId, setSelectedChannelId] = useState<string | null>(
    () => channels[0]?.id || null
  );
  const [groupQuery, setGroupQuery] = useState("");
  const [groupTab, setGroupTab] = useState<GroupFilterTab>("all");
  const [wsFilter, setWsFilter] = useState<string>("__all__");

  const [addChannelOpen, setAddChannelOpen] = useState(false);
  const [addChannelKind, setAddChannelKind] = useState<ExternalChannelKind>("feishu");
  const [newChannelName, setNewChannelName] = useState("");
  const [newChannelAccount, setNewChannelAccount] = useState("");

  const [addGroupOpen, setAddGroupOpen] = useState(false);
  const [newGroupName, setNewGroupName] = useState("");
  const [newGroupWsId, setNewGroupWsId] = useState("");
  const [newGroupScope, setNewGroupScope] = useState<ExternalIngestScope>("mentions_and_todos");

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const channelKindOptions = useMemo(
    () =>
      CHANNEL_CATALOG.map((item) => ({
        value: item.kind,
        label: String(t(item.labelKey as never)),
      })),
    [t]
  );

  const wsFilterOptions = useMemo(
    () => [
      { value: "__all__", label: t("contacts:team.notifAllProjects") },
      ...rootWorkspaces.map((w) => ({ value: w.id, label: w.name })),
    ],
    [rootWorkspaces, t]
  );

  const wsAssignOptions = useMemo(
    () => [
      { value: "", label: t("contacts:team.notifUnboundProject") },
      ...rootWorkspaces.map((w) => ({ value: w.id, label: w.name })),
    ],
    [rootWorkspaces, t]
  );

  const scopeOptions = useMemo(
    () => [
      { value: "mentions_and_todos", label: t("contacts:team.scopeMentions") },
      { value: "assigned_only", label: t("contacts:team.scopeAssigned") },
      { value: "all_changes", label: t("contacts:team.scopeAllChanges") },
      { value: "muted", label: t("contacts:team.scopeMuted") },
    ],
    [t]
  );

  const channelCountByKind = useMemo(() => {
    const map = new Map<ExternalChannelKind, number>();
    for (const ch of channels) {
      map.set(ch.kind, (map.get(ch.kind) || 0) + 1);
    }
    return map;
  }, [channels]);

  const totalActiveGroups = useMemo(
    () => channels.reduce((sum, ch) => sum + ch.groups.filter((g) => g.enabled).length, 0),
    [channels]
  );

  const activeChannel: ExternalNotifChannel | null =
    channels.find((c) => c.id === selectedChannelId) || channels[0] || null;

  const visibleGroups = useMemo(() => {
    if (!activeChannel) return [];
    const q = groupQuery.trim().toLowerCase();
    return activeChannel.groups.filter((g) => {
      if (groupTab === "enabled" && !g.enabled) return false;
      if (groupTab === "muted" && g.enabled) return false;
      if (wsFilter !== "__all__" && g.defaultWorkspaceId !== wsFilter) return false;
      if (q && !g.name.toLowerCase().includes(q)) return false;
      return true;
    });
  }, [activeChannel, groupTab, wsFilter, groupQuery]);

  const channelMeta = (kind: ExternalChannelKind) =>
    CHANNEL_CATALOG.find((c) => c.kind === kind) || CHANNEL_CATALOG[0];

  const openAddChannelModal = (kind: ExternalChannelKind) => {
    const meta = channelMeta(kind);
    setAddChannelKind(kind);
    setNewChannelName(String(t(meta.labelKey as never)));
    setNewChannelAccount("");
    setAddChannelOpen(true);
  };

  const handleChangeModalKind = (nextKind: string) => {
    const kind = nextKind as ExternalChannelKind;
    const prevDefault = String(t(channelMeta(addChannelKind).labelKey as never));
    setAddChannelKind(kind);
    if (!newChannelName.trim() || newChannelName.trim() === prevDefault) {
      setNewChannelName(String(t(channelMeta(kind).labelKey as never)));
    }
  };

  const handleCreateChannel = () => {
    const cleanName = newChannelName.trim();
    if (!cleanName) return;
    const created: ExternalNotifChannel = {
      id: `notif_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
      kind: addChannelKind,
      name: cleanName,
      status: "connected",
      accountHint: newChannelAccount.trim(),
      groups: [],
      createdAt: Math.floor(Date.now() / 1000),
    };
    saveExternalNotifChannel(created);
    setSelectedChannelId(created.id);
    setAddChannelOpen(false);
    toast(t("contacts:team.notifChannelAddedToast", { name: cleanName }));
  };

  const handleCreateGroup = () => {
    if (!activeChannel) return;
    const cleanName = newGroupName.trim();
    if (!cleanName) return;
    const nextGroup: ExternalNotifGroup = {
      id: `grp_${Date.now()}_${Math.random().toString(36).slice(2, 5)}`,
      name: cleanName,
      memberCount: 0,
      kindLabel: activeChannel.name,
      defaultWorkspaceId: newGroupWsId || rootWorkspaces[0]?.id || "",
      ingestScope: newGroupScope,
      requireHumanPushback: true,
      enabled: newGroupScope !== "muted",
      lastSyncedAt: Math.floor(Date.now() / 1000),
    };
    saveExternalNotifChannel({
      ...activeChannel,
      groups: [nextGroup, ...activeChannel.groups],
    });
    setNewGroupName("");
    setAddGroupOpen(false);
    toast(t("contacts:team.notifGroupAddedToast", { name: cleanName }));
  };

  const updateGroup = (groupId: string, patch: Partial<ExternalNotifGroup>) => {
    if (!activeChannel) return;
    saveExternalNotifChannel({
      ...activeChannel,
      groups: activeChannel.groups.map((g) => (g.id === groupId ? { ...g, ...patch } : g)),
    });
  };

  const enabledGroupCount = activeChannel
    ? activeChannel.groups.filter((g) => g.enabled).length
    : 0;
  const mutedGroupCount = activeChannel
    ? activeChannel.groups.filter((g) => !g.enabled).length
    : 0;

  return (
    <div className="tm-stage one-view-enter">
      {/* Unified Team Hub Page Header */}
      <header className="tm-page-header" data-tauri-drag-region>
        <div className="tm-page-header-left">
          <h1>{t("contacts:team.navNotifications")}</h1>
          <span className="tm-topbar-sub">
            {channels.length > 0
              ? t("contacts:team.notifHeaderSummary", {
                  channels: channels.length,
                  groups: totalActiveGroups,
                })
              : t("contacts:team.notifHeaderEmptySub")}
          </span>
        </div>

        <div className="tm-page-header-right">
          {activeChannel && (
            <button
              type="button"
              className="tm-hdr-btn"
              onClick={() => {
                setNewGroupWsId(rootWorkspaces[0]?.id || "");
                setAddGroupOpen(true);
              }}
            >
              {t("contacts:team.notifAddGroupBtn")}
            </button>
          )}
          <button
            type="button"
            className="tm-hdr-btn is-primary"
            onClick={() => openAddChannelModal("feishu")}
          >
            <PlusIcon size={13.5} />
            <span>{t("contacts:team.notifAddChannelBtn")}</span>
          </button>
        </div>
      </header>

      <div className="tm-scroll">
        <div className="tm-inner">
          {/* Section 1: Connected Channels & Whitelisted Groups (rendered when >= 1 channel connected) */}
          {channels.length > 0 && activeChannel && (
            <section className="tm-section">
              <div className="tm-section-head">
                <div className="tm-section-head-left">
                  <h3>{t("contacts:team.notifConnectedHeading")}</h3>
                  <span className="tm-section-count">{channels.length}</span>
                </div>
                <span className="tm-section-desc">{t("contacts:team.notifSideFootHint")}</span>
              </div>

              {/* Selectable Connected Channel Pills */}
              <div className="tm-notif-channel-strip" role="tablist">
                {channels.map((ch) => {
                  const meta = channelMeta(ch.kind);
                  const onCount = ch.groups.filter((g) => g.enabled).length;
                  const isActiveCh = activeChannel.id === ch.id;
                  return (
                    <button
                      key={ch.id}
                      type="button"
                      role="tab"
                      aria-selected={isActiveCh}
                      className={`tm-notif-channel-card ${isActiveCh ? "is-active" : ""}`}
                      onClick={() => setSelectedChannelId(ch.id)}
                    >
                      <span
                        className="tm-cli-mono is-sm"
                        style={{ backgroundColor: meta.bg, color: meta.color }}
                      >
                        {meta.badge}
                      </span>
                      <span className="tm-notif-channel-copy">
                        <strong>{ch.name}</strong>
                        <span>
                          <span
                            className={`tm-status-dot ${
                              ch.status === "connected" ? "is-ok" : "is-warn"
                            }`}
                            aria-hidden="true"
                          />
                          {ch.accountHint || t("contacts:team.notifConnectedTag")}
                        </span>
                      </span>
                      <span className="tm-notif-channel-ratio">
                        {onCount}/{ch.groups.length}
                      </span>
                    </button>
                  );
                })}
              </div>

              {/* Active Channel Whitelisted Workgroups Card */}
              <div className="tm-table-card">
                <div className="tm-notif-panel-head">
                  <div className="tm-notif-panel-title">
                    <span
                      className="tm-cli-mono is-xs"
                      style={{
                        backgroundColor: channelMeta(activeChannel.kind).bg,
                        color: channelMeta(activeChannel.kind).color,
                      }}
                    >
                      {channelMeta(activeChannel.kind).badge}
                    </span>
                    <strong>{activeChannel.name}</strong>
                    <span className="tm-soft-badge is-green">
                      {t("contacts:team.notifConnectedTag")}
                    </span>
                  </div>

                  <div className="tm-notif-panel-actions">
                    <button
                      type="button"
                      className="tm-hdr-btn is-compact"
                      onClick={() => {
                        deleteExternalNotifChannel(activeChannel.id);
                        setSelectedChannelId(null);
                        toast(
                          t("contacts:team.notifChannelRemovedToast", { name: activeChannel.name })
                        );
                      }}
                    >
                      {t("contacts:team.notifDisconnectBtn")}
                    </button>
                    <button
                      type="button"
                      className="tm-hdr-btn is-compact is-primary"
                      onClick={() => {
                        setNewGroupWsId(rootWorkspaces[0]?.id || "");
                        setAddGroupOpen(true);
                      }}
                    >
                      <PlusIcon size={12.5} />
                      <span>{t("contacts:team.notifAddGroupBtn")}</span>
                    </button>
                  </div>
                </div>

                {activeChannel.groups.length > 0 && (
                  <div className="tm-notif-toolbar">
                    <div className="tm-notif-toolbar-left">
                      <div className="tm-filter-tabs" role="tablist">
                        <button
                          type="button"
                          role="tab"
                          aria-selected={groupTab === "enabled"}
                          className={`tm-filter-tab ${groupTab === "enabled" ? "active" : ""}`}
                          onClick={() => setGroupTab("enabled")}
                        >
                          {t("contacts:team.notifTabEnabled", { count: enabledGroupCount })}
                        </button>
                        <button
                          type="button"
                          role="tab"
                          aria-selected={groupTab === "all"}
                          className={`tm-filter-tab ${groupTab === "all" ? "active" : ""}`}
                          onClick={() => setGroupTab("all")}
                        >
                          {t("contacts:team.notifTabAll", { count: activeChannel.groups.length })}
                        </button>
                        <button
                          type="button"
                          role="tab"
                          aria-selected={groupTab === "muted"}
                          className={`tm-filter-tab ${groupTab === "muted" ? "active" : ""}`}
                          onClick={() => setGroupTab("muted")}
                        >
                          {t("contacts:team.notifTabMuted", { count: mutedGroupCount })}
                        </button>
                      </div>

                      <Select
                        size="sm"
                        value={wsFilter}
                        onChange={setWsFilter}
                        options={wsFilterOptions}
                        style={{ width: 134, height: 30, flexShrink: 0 }}
                      />
                    </div>

                    <div className="tm-search-box">
                      <SearchIcon size={13.5} className="tm-search-ico" />
                      <input
                        type="text"
                        value={groupQuery}
                        onChange={(e) => setGroupQuery(e.target.value)}
                        placeholder={t("contacts:team.notifSearchGroupPlaceholder")}
                      />
                    </div>
                  </div>
                )}

                {visibleGroups.length === 0 ? (
                  <div className="tm-notif-inline-empty">
                    <p>
                      {activeChannel.groups.length === 0
                        ? t("contacts:team.notifGroupsEmptyDesc")
                        : t("contacts:team.notifGroupsEmptyTitle")}
                    </p>
                    {activeChannel.groups.length === 0 && (
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        onClick={() => {
                          setNewGroupWsId(rootWorkspaces[0]?.id || "");
                          setAddGroupOpen(true);
                        }}
                      >
                        {t("contacts:team.notifAddGroupBtn")}
                      </button>
                    )}
                  </div>
                ) : (
                  <>
                    <div className="tm-table-head is-notif">
                      <span>{t("contacts:team.colGroupName")}</span>
                      <span>{t("contacts:team.colDefaultProject")}</span>
                      <span>{t("contacts:team.colIngestScope")}</span>
                      <span>{t("contacts:team.colLastSync")}</span>
                      <span className="is-right">{t("contacts:team.colReadOnlyIngest")}</span>
                    </div>

                    <div className="tm-table-body">
                      {visibleGroups.map((grp) => (
                        <div key={grp.id} className="tm-table-row is-notif">
                          <div className="tm-row-cell">
                            <span className="tm-share-live">
                              <span
                                className={`tm-status-dot ${grp.enabled ? "is-ok" : "is-muted"}`}
                                aria-hidden="true"
                              />
                              <strong>{grp.name}</strong>
                            </span>
                            <span>{grp.kindLabel}</span>
                          </div>

                          <div className="tm-row-cell">
                            <Select
                              size="sm"
                              value={grp.defaultWorkspaceId}
                              onChange={(wsId) =>
                                updateGroup(grp.id, { defaultWorkspaceId: wsId })
                              }
                              options={wsAssignOptions}
                              style={{ width: 148, height: 28 }}
                            />
                          </div>

                          <div className="tm-row-cell">
                            <Select
                              size="sm"
                              value={grp.ingestScope}
                              onChange={(scope) =>
                                updateGroup(grp.id, {
                                  ingestScope: scope as ExternalIngestScope,
                                  enabled: scope !== "muted",
                                })
                              }
                              options={scopeOptions}
                              style={{ width: 168, height: 28 }}
                            />
                            <span>{t("contacts:team.notifPushbackHumanHint")}</span>
                          </div>

                          <div className="tm-row-cell">
                            <strong>
                              {grp.lastSyncedAt ? formatTimestamp(grp.lastSyncedAt) : "—"}
                            </strong>
                            <span>
                              {grp.enabled
                                ? t("contacts:team.notifIngestingSub")
                                : t("contacts:team.notifPausedSub")}
                            </span>
                          </div>

                          <div className="tm-row-actions">
                            <button
                              type="button"
                              role="switch"
                              aria-checked={grp.enabled}
                              className={`one-toggle ${grp.enabled ? "is-on" : ""}`}
                              onClick={() => updateGroup(grp.id, { enabled: !grp.enabled })}
                            >
                              <span className="one-toggle-knob" />
                            </button>
                          </div>
                        </div>
                      ))}
                    </div>
                  </>
                )}
              </div>
            </section>
          )}

          {/* Section 2: Connectable Collaboration Channels Catalog (matches CLI Discover Grid) */}
          <section className="tm-section">
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>
                  {channels.length > 0
                    ? t("contacts:team.notifMoreChannelsHeading")
                    : t("contacts:team.notifCatalogHeading")}
                </h3>
                <span className="tm-section-count">{CHANNEL_CATALOG.length}</span>
              </div>
              <span className="tm-section-desc">{t("contacts:team.notifCatalogHint")}</span>
            </div>

            <div className="tm-squad-grid">
              {CHANNEL_CATALOG.map((item) => {
                const count = channelCountByKind.get(item.kind) || 0;
                return (
                  <article key={item.kind} className="tm-discover-card">
                    <div className="tm-discover-top">
                      <span
                        className="tm-cli-mono is-sm"
                        style={{ backgroundColor: item.bg, color: item.color }}
                      >
                        {item.badge}
                      </span>
                      <div className="tm-row-identity-copy">
                        <div className="tm-row-name-line">
                          <strong>{String(t(item.labelKey as never))}</strong>
                          {count > 0 && (
                            <span className="tm-soft-badge is-green">
                              {t("contacts:team.notifConnectedCountBadge", { count })}
                            </span>
                          )}
                        </div>
                        <p>{String(t(item.descKey as never))}</p>
                      </div>
                    </div>

                    <div className="tm-discover-foot">
                      <span className="tm-squad-time">{String(t(item.tagKey as never))}</span>
                      <button
                        type="button"
                        className="tm-link-btn"
                        onClick={() => openAddChannelModal(item.kind)}
                      >
                        {t("contacts:team.cliConnectNowLink")} ›
                      </button>
                    </div>
                  </article>
                );
              })}
            </div>
          </section>

          {/* Subtle Inline Safety Guardrail Note */}
          <div className="tm-notif-guardrail-wrap">
            <div className="tm-safety-banner">
              <ShieldCheckIcon size={14} className="tm-safety-ico" />
              <strong>{t("contacts:team.notifSafetyTitle")}</strong>
              <span className="tm-safety-sep" aria-hidden="true" />
              <span>{t("contacts:team.notifSafetyBody")}</span>
            </div>
            <p className="tm-notif-footnote">{t("contacts:team.notifScopeFootnote")}</p>
          </div>
        </div>
      </div>

      {addChannelOpen && (
        <Modal
          title={t("contacts:team.notifAddChannelTitle")}
          size="compact"
          onClose={() => setAddChannelOpen(false)}
          footer={
            <>
              <button type="button" className="btn" onClick={() => setAddChannelOpen(false)}>
                {t("common:actions.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={!newChannelName.trim()}
                onClick={handleCreateChannel}
              >
                {t("contacts:team.notifConnectSubmit")}
              </button>
            </>
          }
        >
          <div className="tm-form-stack">
            <div className="field">
              <label className="field-label-text">{t("contacts:team.notifPlatformLabel")}</label>
              <Select
                value={addChannelKind}
                onChange={handleChangeModalKind}
                options={channelKindOptions}
              />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.notifChannelNameLabel")}</label>
              <input
                type="text"
                autoFocus
                value={newChannelName}
                onChange={(e) => setNewChannelName(e.target.value)}
                placeholder={t("contacts:team.notifChannelNamePlaceholder")}
              />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.notifAccountHintLabel")}</label>
              <input
                type="text"
                value={newChannelAccount}
                onChange={(e) => setNewChannelAccount(e.target.value)}
                placeholder={t("contacts:team.notifAccountHintPlaceholder")}
              />
            </div>
          </div>
        </Modal>
      )}

      {addGroupOpen && activeChannel && (
        <Modal
          title={t("contacts:team.notifAddGroupBtn")}
          size="compact"
          onClose={() => setAddGroupOpen(false)}
          footer={
            <>
              <button type="button" className="btn" onClick={() => setAddGroupOpen(false)}>
                {t("common:actions.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={!newGroupName.trim()}
                onClick={handleCreateGroup}
              >
                {t("contacts:modal.submitSave")}
              </button>
            </>
          }
        >
          <div className="tm-form-stack">
            <div className="field">
              <label className="field-label-text">{t("contacts:team.colGroupName")}</label>
              <input
                type="text"
                autoFocus
                value={newGroupName}
                onChange={(e) => setNewGroupName(e.target.value)}
                placeholder={t("contacts:team.notifGroupNamePlaceholder")}
              />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.colDefaultProject")}</label>
              <Select value={newGroupWsId} onChange={setNewGroupWsId} options={wsAssignOptions} />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.colIngestScope")}</label>
              <Select
                value={newGroupScope}
                onChange={(v) => setNewGroupScope(v as ExternalIngestScope)}
                options={scopeOptions}
              />
            </div>
          </div>
        </Modal>
      )}
    </div>
  );
};
