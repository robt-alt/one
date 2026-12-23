import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Memory, MemoryReviewAction } from "@/shared/types/domain";
import { formatTimestamp } from "@/shared/utils/formatters";

export const VaultView: React.FC = () => {
  const { t } = useTranslation(["vault", "common"]);
  const vaultSelection = useAppStore((s) => s.vaultSelection);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const memories = useAppStore((s) => s.memories);
  const skills = useAppStore((s) => s.skills);
  const agents = useAppStore((s) => s.agents);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const openModal = useAppStore((s) => s.openModal);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const setTab = useAppStore((s) => s.setTab);
  const toast = useAppStore((s) => s.toast);

  const [busyId, setBusyId] = useState<string | null>(null);

  const q = searchQuery.trim().toLowerCase();
  const rootProjects = useMemo(
    () => workspaces.filter((w) => !w.parent_id),
    [workspaces]
  );
  const rootById = useMemo(
    () => new Map(rootProjects.map((w) => [w.id, w])),
    [rootProjects]
  );
  const roomNameById = useMemo(
    () => new Map(rooms.map((r) => [r.id, r.name])),
    [rooms]
  );

  const handleReview = async (
    mem: Memory,
    action: MemoryReviewAction,
    targetRootId?: string | null
  ) => {
    if (busyId) return;
    setBusyId(mem.id);
    try {
      await ipc.reviewMemory(mem.id, action, targetRootId);
      if (action === "approve_project") {
        toast(t("vault:memories.approvedProjectToast"));
      } else if (action === "approve_global") {
        toast(t("vault:memories.approvedGlobalToast"));
      } else {
        toast(t("vault:memories.dismissedToast"));
      }
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleJumpToSource = (roomId: string, msgId: number) => {
    setTab("messages");
    void jumpToMessage(roomId, msgId);
  };

  const matchesQuery = (m: Memory) =>
    !q ||
    m.title.toLowerCase().includes(q) ||
    m.content.toLowerCase().includes(q) ||
    m.tags.some((tag) => tag.toLowerCase().includes(q));

  const renderSourceAnchor = (m: Memory) => {
    const ref = m.evidence_refs[m.evidence_refs.length - 1];
    const rid = ref?.room_id || m.source_room_id || "";
    const msgId = ref?.msg_id ?? m.source_msg_id ?? null;
    const roomLabel = ref?.room_name || (rid ? roomNameById.get(rid) : "") || "";
    if (!rid && !roomLabel) return null;

    if (rid && msgId && msgId > 0) {
      return (
        <button
          type="button"
          className="vault-source-link"
          onClick={() => handleJumpToSource(rid, msgId)}
        >
          {t("vault:memories.sourceMsgAnchor", {
            room: roomLabel || t("vault:memories.sourceGroupFallback"),
            id: msgId,
          })}
        </button>
      );
    }
    if (roomLabel) {
      return (
        <span className="vault-source-text">
          {t("vault:memories.sourceRoomOnly", { room: roomLabel })}
        </span>
      );
    }
    return null;
  };

  const renderSourceKindTag = (m: Memory) => {
    if (m.source_kind === "critique") {
      return (
        <span className="vault-kind-tag is-critique">
          {t("vault:memories.sourceCritique")}
        </span>
      );
    }
    if (m.source_kind === "agent_proposal") {
      return (
        <span className="vault-kind-tag is-proposal">
          {t("vault:memories.sourceProposal")}
        </span>
      );
    }
    return null;
  };

  if (vaultSelection.kind === "skills") {
    const filteredSkills = skills.filter(
      (s) =>
        !q ||
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.instructions.toLowerCase().includes(q)
    );
    return (
      <div className="detail-view">
        <div className="detail-shell">
          <div className="detail-card">
            <div className="vault-header-row">
              <div>
                <h2 className="vault-heading">{t("vault:skills.heading")}</h2>
                <div className="vault-subtitle">{t("vault:skills.subtitle")}</div>
              </div>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => openModal({ type: "skill", existing: null })}
              >
                ＋ {t("vault:skills.addBtn")}
              </button>
            </div>

            <div className="card-grid vault-card-grid">
              {filteredSkills.length === 0 ? (
                <div className="empty-inline">{t("vault:skills.empty")}</div>
              ) : (
                filteredSkills.map((sk) => (
                  <div
                    key={sk.id}
                    className={`item-card ${sk.enabled ? "" : "is-disabled-card"}`}
                  >
                    <div className="item-card-head">
                      <span className="item-card-title">🧩 {sk.name}</span>
                      <span className={`badge ${sk.enabled ? "ok" : ""}`}>
                        {sk.enabled ? t("vault:memories.enable") : t("vault:memories.disable")}
                      </span>
                    </div>
                    {sk.description && (
                      <div className="vault-skill-desc">{sk.description}</div>
                    )}
                    <div className="item-card-body">{sk.instructions}</div>
                    <div className="item-card-actions">
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => void ipc.updateSkill(sk.id, { enabled: !sk.enabled })}
                      >
                        {sk.enabled ? t("vault:memories.disable") : t("vault:memories.enable")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => openModal({ type: "skill", existing: sk })}
                      >
                        {t("common:actions.edit")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-danger-ghost"
                        onClick={() =>
                          openModal({
                            type: "confirm",
                            title: t("common:actions.delete"),
                            message: t("vault:skills.deleteConfirm", { name: sk.name }),
                            danger: true,
                            confirmLabel: t("common:actions.delete"),
                            onConfirm: async () => {
                              await ipc.deleteSkill(sk.id);
                              toast(t("vault:skills.deleted"));
                            },
                          })
                        }
                      >
                        {t("common:actions.delete")}
                      </button>
                    </div>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      </div>
    );
  }

  const activeProject =
    vaultSelection.kind === "project" ? rootById.get(vaultSelection.rootWorkspaceId) || null : null;

  const isProjectView = Boolean(activeProject);
  const globalApprovedCount = memories.filter(
    (m) => m.status === "approved" && m.enabled && m.scope === "global"
  ).length;

  const pendingList = memories.filter((m) => {
    if (m.status !== "pending" || !matchesQuery(m)) return false;
    if (activeProject) {
      return m.root_workspace_id === activeProject.id;
    }
    return !m.root_workspace_id || !rootById.has(m.root_workspace_id);
  });

  const approvedList = memories.filter((m) => {
    if (m.status !== "approved" || !matchesQuery(m)) return false;
    if (activeProject) {
      return m.scope === "project" && m.root_workspace_id === activeProject.id;
    }
    return m.scope === "global" || m.scope === "agent" || !rootById.has(m.root_workspace_id);
  });

  return (
    <div className="detail-view">
      <div className="detail-shell">
        <div className="detail-card">
          <div className="vault-header-row">
            <div>
              <h2 className="vault-heading">
                {activeProject
                  ? t("vault:memories.projectHeading", { project: activeProject.name })
                  : t("vault:memories.globalHeading")}
              </h2>
              <div className="vault-subtitle">
                {activeProject
                  ? t("vault:memories.projectSubtitle", {
                      pending: pendingList.length,
                      approved: approvedList.length,
                      globalCount: globalApprovedCount,
                    })
                  : t("vault:memories.globalSubtitle")}
              </div>
            </div>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() =>
                openModal({
                  type: "memory",
                  existing: null,
                  prefill: activeProject
                    ? { scope: "project", root_workspace_id: activeProject.id }
                    : { scope: "global" },
                })
              }
            >
              ＋ {activeProject ? t("vault:memories.addProjectBtn") : t("vault:memories.addBtn")}
            </button>
          </div>

          {pendingList.length > 0 && (
            <section className="vault-section">
              <div className="vault-section-head">
                <div className="vault-section-title-row">
                  <h3 className="vault-section-title">{t("vault:memories.pendingSectionTitle")}</h3>
                  <span className="vault-pending-pill">{pendingList.length}</span>
                </div>
                <span className="vault-section-hint">
                  {t("vault:memories.pendingSectionHint")}
                </span>
              </div>

              <div className="card-grid">
                {pendingList.map((m) => {
                  const isBusy = busyId === m.id;
                  const targetRoot = activeProject?.id || m.root_workspace_id || rootProjects[0]?.id || "";
                  return (
                    <div key={m.id} className="item-card vault-pending-card">
                      <div className="item-card-head">
                        <span className="item-card-title">{m.title}</span>
                        <div className="vault-card-tags">
                          {renderSourceKindTag(m)}
                          {m.evidence_count > 1 && (
                            <span className="vault-evidence-badge">
                              {t("vault:memories.evidenceCount", { count: m.evidence_count })}
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="item-card-body">{m.content}</div>

                      <div className="vault-meta-row">
                        {renderSourceAnchor(m)}
                        <span className="vault-time-text">{formatTimestamp(m.updated_at)}</span>
                      </div>

                      <div className="item-card-actions vault-review-actions">
                        {targetRoot && (
                          <button
                            type="button"
                            className="btn btn-primary btn-sm"
                            disabled={isBusy}
                            onClick={() => void handleReview(m, "approve_project", targetRoot)}
                          >
                            {t("vault:memories.approveProjectBtn")}
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={isBusy}
                          onClick={() => void handleReview(m, "approve_global")}
                        >
                          {t("vault:memories.approveGlobalBtn")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-ghost"
                          disabled={isBusy}
                          onClick={() => void handleReview(m, "dismiss")}
                        >
                          {t("vault:memories.dismissBtn")}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          )}

          <section className="vault-section">
            <div className="vault-section-head">
              <div className="vault-section-title-row">
                <h3 className="vault-section-title">
                  {isProjectView
                    ? t("vault:memories.approvedProjectSectionTitle")
                    : t("vault:memories.approvedGlobalSectionTitle")}
                </h3>
                <span className="badge">{approvedList.length}</span>
              </div>
            </div>

            <div className="card-grid">
              {approvedList.length === 0 ? (
                <div className="empty-inline">
                  {isProjectView
                    ? t("vault:memories.emptyProject")
                    : t("vault:memories.empty")}
                </div>
              ) : (
                approvedList.map((m) => {
                  const owner = m.agent_id ? agents.find((a) => a.id === m.agent_id)?.name : "";
                  const originProject = m.root_workspace_id
                    ? rootById.get(m.root_workspace_id)
                    : null;
                  const isBusy = busyId === m.id;
                  return (
                    <div
                      key={m.id}
                      className={`item-card ${m.enabled ? "" : "is-disabled-card"}`}
                    >
                      <div className="item-card-head">
                        <span className="item-card-title">{m.title}</span>
                        <div className="vault-card-tags">
                          {m.evidence_count > 1 && (
                            <span className="vault-evidence-badge">
                              {t("vault:memories.evidenceCount", { count: m.evidence_count })}
                            </span>
                          )}
                          <span className={`badge ${m.scope === "global" ? "primary" : ""}`}>
                            {m.scope === "global"
                              ? t("vault:memories.globalTag")
                              : m.scope === "project"
                                ? t("vault:memories.projectTag")
                                : t("vault:memories.agentTag", { name: owner || "" })}
                          </span>
                        </div>
                      </div>

                      <div className="item-card-body">{m.content}</div>

                      <div className="vault-meta-row">
                        {renderSourceAnchor(m)}
                        <span className="vault-time-text">{formatTimestamp(m.updated_at)}</span>
                      </div>

                      <div className="item-card-actions">
                        {m.scope === "project" && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={isBusy}
                            onClick={() => void handleReview(m, "approve_global")}
                          >
                            {t("vault:memories.switchToGlobalBtn")}
                          </button>
                        )}
                        {m.scope === "global" && originProject && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={isBusy}
                            onClick={() =>
                              void handleReview(m, "approve_project", originProject.id)
                            }
                          >
                            {t("vault:memories.switchToProjectBtn", {
                              project: originProject.name,
                            })}
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => void ipc.updateMemory(m.id, { enabled: !m.enabled })}
                        >
                          {m.enabled ? t("vault:memories.disable") : t("vault:memories.enable")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => openModal({ type: "memory", existing: m })}
                        >
                          {t("common:actions.edit")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-ghost"
                          onClick={() =>
                            openModal({
                              type: "confirm",
                              title: t("common:actions.delete"),
                              message: t("vault:memories.deleteConfirm", { title: m.title }),
                              danger: true,
                              confirmLabel: t("common:actions.delete"),
                              onConfirm: async () => {
                                await ipc.deleteMemory(m.id);
                                toast(t("vault:memories.deleted"));
                              },
                            })
                          }
                        >
                          {t("common:actions.delete")}
                        </button>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
};
