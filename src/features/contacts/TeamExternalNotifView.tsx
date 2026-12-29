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

const CHANNEL_CATALOG: Array<{
  kind: ExternalChannelKind;
  badge: string;
  color: string;
  labelKey: string;
}> = [
  { kind: "feishu", badge: "飞", color: "#2563eb", labelKey: "contacts:team.notifKinds.feishu" },
  { kind: "dingtalk", badge: "钉", color: "#0284c7", labelKey: "contacts:team.notifKinds.dingtalk" },
  { kind: "wecom", badge: "企", color: "#15803d", labelKey: "contacts:team.notifKinds.wecom" },
  { kind: "slack", badge: "S", color: "#7c3aed", labelKey: "contacts:team.notifKinds.slack" },
  { kind: "imap", badge: "邮", color: "#475569", labelKey: "contacts:team.notifKinds.imap" },
  { kind: "teams", badge: "T", color: "#4f46e5", labelKey: "contacts:team.notifKinds.teams" },
  { kind: "webhook", badge: "W", color: "#0f766e", labelKey: "contacts:team.notifKinds.webhook" },
];

type GroupFilterTab = "enabled" | "all" | "muted";

/**
 * 03-I · External Notifications (`外部通知`).
 * Manages real user-configured external IM / email / webhook channels and their
 * read-only whitelisted workgroups with default project binding and locked safety guardrails.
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
  const [channelQuery, setChannelQuery] = useState("");
  const [groupQuery, setGroupQuery] = useState("");
  const [groupTab, setGroupTab] = useState<GroupFilterTab>("all");
  const [wsFilter, setWsFilter] = useState<string>("__all__");

  const [addChannelKind, setAddChannelKind] = useState<ExternalChannelKind | null>(null);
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

  const activeChannel: ExternalNotifChannel | null =
    channels.find((c) => c.id === selectedChannelId) || channels[0] || null;

  const filteredChannels = useMemo(() => {
    const q = channelQuery.trim().toLowerCase();
    if (!q) return channels;
    return channels.filter((c) => c.name.toLowerCase().includes(q));
  }, [channels, channelQuery]);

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

  const openAddChannelModal = (kind: ExternalChannelKind) => {
    const meta = CHANNEL_CATALOG.find((c) => c.kind === kind);
    setAddChannelKind(kind);
    setNewChannelName(meta ? String(t(meta.labelKey as never)) : kind);
    setNewChannelAccount("");
  };

  const handleCreateChannel = () => {
    if (!addChannelKind) return;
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
    setAddChannelKind(null);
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

  const channelMeta = (kind: ExternalChannelKind) =>
    CHANNEL_CATALOG.find((c) => c.kind === kind) || CHANNEL_CATALOG[0];

  const enabledGroupCount = activeChannel
    ? activeChannel.groups.filter((g) => g.enabled).length
    : 0;
  const mutedGroupCount = activeChannel
    ? activeChannel.groups.filter((g) => !g.enabled).length
    : 0;

  return (
    <div className="tm-notif-shell one-view-enter">
      {/* Left Channel Rail */}
      <aside className="tm-notif-side">
        <div className="tm-notif-side-head" data-tauri-drag-region>
          <h2>{t("contacts:team.navNotifications")}</h2>
          <button
            type="button"
            className="tm-sidenav-mini-btn"
            title={t("contacts:team.notifAddChannelBtn")}
            onClick={() => openAddChannelModal("feishu")}
          >
            <PlusIcon size={13} />
          </button>
        </div>

        <div className="tm-notif-side-search">
          <div className="tm-search-box is-full">
            <SearchIcon size={13} className="tm-search-ico" />
            <input
              type="text"
              value={channelQuery}
              onChange={(e) => setChannelQuery(e.target.value)}
              placeholder={t("contacts:team.notifSearchChannelPlaceholder")}
            />
          </div>
        </div>

        <div className="tm-notif-side-list">
          <div className="tm-sidenav-group-head">
            <span>{t("contacts:team.notifConnectedHeading")}</span>
            <span className="tm-sidenav-count">{filteredChannels.length}</span>
          </div>

          {filteredChannels.length === 0 ? (
            <div className="tm-inline-empty">{t("contacts:team.notifNoChannelsYet")}</div>
          ) : (
            filteredChannels.map((ch) => {
              const meta = channelMeta(ch.kind);
              const onCount = ch.groups.filter((g) => g.enabled).length;
              const isActiveCh = activeChannel?.id === ch.id;
              return (
                <button
                  key={ch.id}
                  type="button"
                  className={`tm-channel-row ${isActiveCh ? "active" : ""}`}
                  onClick={() => setSelectedChannelId(ch.id)}
                >
                  <span
                    className={`tm-channel-badge ${isActiveCh ? "is-active-obsidian" : "is-soft"}`}
                  >
                    {meta.badge}
                  </span>
                  <span className="tm-channel-copy">
                    <strong>{ch.name}</strong>
                    <span>
                      <span
                        className={`tm-status-dot ${ch.status === "connected" ? "is-ok" : "is-warn"}`}
                        aria-hidden="true"
                      />
                      {ch.accountHint || t("contacts:team.notifConnectedTag")}
                    </span>
                  </span>
                  <span className="tm-channel-ratio">
                    {onCount}/{ch.groups.length}
                  </span>
                </button>
              );
            })
          )}

          <div className="tm-sidenav-divider" />
          <div className="tm-sidenav-group-head">
            <span>{t("contacts:team.notifMoreChannelsHeading")}</span>
          </div>

          {CHANNEL_CATALOG.map((item) => (
            <button
              key={item.kind}
              type="button"
              className="tm-channel-add-row"
              onClick={() => openAddChannelModal(item.kind)}
            >
              <span className="tm-channel-badge is-soft">{item.badge}</span>
              <span className="tm-sidenav-label">{String(t(item.labelKey as never))}</span>
              <PlusIcon size={12} />
            </button>
          ))}
        </div>

        <div className="tm-notif-side-foot">{t("contacts:team.notifSideFootHint")}</div>
      </aside>

      {/* Right Main Whitelisted Groups Stage */}
      <section className="tm-notif-main">
        {activeChannel ? (
          <>
            <header className="tm-topbar is-notif-head" data-tauri-drag-region>
              <div className="tm-topbar-left">
                <span
                  className="tm-channel-badge is-sm"
                  style={{
                    color: channelMeta(activeChannel.kind).color,
                    backgroundColor: `${channelMeta(activeChannel.kind).color}16`,
                  }}
                >
                  {channelMeta(activeChannel.kind).badge}
                </span>
                <h1>{activeChannel.name}</h1>
                <span className="tm-share-live">
                  <span className="tm-status-dot is-ok" aria-hidden="true" />
                  <span className="tm-topbar-sub">{t("contacts:team.notifConnectedTag")}</span>
                </span>
              </div>

              <div className="tm-topbar-right">
                <button
                  type="button"
                  className="tm-hdr-btn"
                  onClick={() => {
                    deleteExternalNotifChannel(activeChannel.id);
                    setSelectedChannelId(null);
                    toast(t("contacts:team.notifChannelRemovedToast", { name: activeChannel.name }));
                  }}
                >
                  {t("contacts:team.notifDisconnectBtn")}
                </button>
                <button
                  type="button"
                  className="tm-hdr-btn is-primary"
                  onClick={() => {
                    setNewGroupWsId(rootWorkspaces[0]?.id || "");
                    setAddGroupOpen(true);
                  }}
                >
                  {t("contacts:team.notifAddGroupBtn")}
                </button>
              </div>
            </header>

            <div className="tm-scroll is-fixed-stage">
              <div className="tm-inner is-fixed-stage">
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

                {visibleGroups.length === 0 ? (
                  <div className="tm-empty-card">
                    <h4>{t("contacts:team.notifGroupsEmptyTitle")}</h4>
                    <p>{t("contacts:team.notifGroupsEmptyDesc")}</p>
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={() => {
                        setNewGroupWsId(rootWorkspaces[0]?.id || "");
                        setAddGroupOpen(true);
                      }}
                    >
                      {t("contacts:team.notifAddGroupBtn")}
                    </button>
                  </div>
                ) : (
                  <div className="tm-table-card is-scroll-card is-fill-card">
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
                  </div>
                )}
              </div>
            </div>

            {/* Pinned Bottom Safety Guardrail Footer (03-I Penpot spec) */}
            <footer className="tm-notif-footer">
              <div className="tm-safety-banner">
                <ShieldCheckIcon size={14} className="tm-safety-ico" />
                <strong>{t("contacts:team.notifSafetyTitle")}</strong>
                <span className="tm-safety-sep" aria-hidden="true" />
                <span>{t("contacts:team.notifSafetyBody")}</span>
              </div>
              <p className="tm-notif-footnote">{t("contacts:team.notifScopeFootnote")}</p>
            </footer>
          </>
        ) : (
          <>
            <div className="tm-scroll is-fixed-stage">
              <div className="tm-inner is-fixed-stage">
                <div className="tm-empty-card">
                  <h4>{t("contacts:team.notifEmptyStageTitle")}</h4>
                  <p>{t("contacts:team.notifEmptyStageDesc")}</p>
                  <div className="tm-empty-actions">
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={() => openAddChannelModal("feishu")}
                    >
                      {t("contacts:team.notifAddChannelBtn")}
                    </button>
                  </div>
                </div>
              </div>
            </div>
            <footer className="tm-notif-footer">
              <div className="tm-safety-banner">
                <ShieldCheckIcon size={14} className="tm-safety-ico" />
                <strong>{t("contacts:team.notifSafetyTitle")}</strong>
                <span className="tm-safety-sep" aria-hidden="true" />
                <span>{t("contacts:team.notifSafetyBody")}</span>
              </div>
              <p className="tm-notif-footnote">{t("contacts:team.notifScopeFootnote")}</p>
            </footer>
          </>
        )}
      </section>

      {addChannelKind && (
        <Modal
          title={t("contacts:team.notifAddChannelTitle")}
          size="compact"
          onClose={() => setAddChannelKind(null)}
          footer={
            <>
              <button type="button" className="btn" onClick={() => setAddChannelKind(null)}>
                {t("common:actions.cancel")}
              </button>
              <button type="button" className="btn btn-primary" onClick={handleCreateChannel}>
                {t("contacts:team.notifConnectSubmit")}
              </button>
            </>
          }
        >
          <div className="tm-form-stack">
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
              <button type="button" className="btn btn-primary" onClick={handleCreateGroup}>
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
