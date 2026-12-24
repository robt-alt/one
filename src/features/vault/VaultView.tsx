import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Memory, MemoryReviewAction } from "@/shared/types/domain";
import {
  ArrowUpRightIcon,
  ChevronRightIcon,
  FolderIcon,
  GlobeIcon,
  PlusIcon,
  PuzzleIcon,
} from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";

type StatusFilter = "all" | "enabled" | "disabled";

export const VaultView: React.FC = () => {
  const { t } = useTranslation(["vault", "common"]);
  const vaultSelection = useAppStore((s) => s.vaultSelection);
  const setVaultSelection = useAppStore((s) => s.setVaultSelection);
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
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");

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

  // Pending experiences sitting inside individual projects (for quick-jump nudge on Global view).
  const projectPendingSummaries = useMemo(() => {
    const counts = new Map<string, number>();
    for (const m of memories) {
      if (m.status !== "pending") continue;
      if (m.root_workspace_id && rootById.has(m.root_workspace_id)) {
        counts.set(m.root_workspace_id, (counts.get(m.root_workspace_id) || 0) + 1);
      }
    }
    return Array.from(counts.entries())
      .map(([rootId, count]) => ({
        rootId,
        name: rootById.get(rootId)?.name || "",
        count,
      }))
      .filter((x) => x.name && x.count > 0);
  }, [memories, rootById]);

  const totalProjectPending = useMemo(
    () => projectPendingSummaries.reduce((sum, item) => sum + item.count, 0),
    [projectPendingSummaries]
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
          <span>
            {t("vault:memories.sourceMsgAnchor", {
              room: roomLabel || t("vault:memories.sourceGroupFallback"),
              id: msgId,
            })}
          </span>
          <ArrowUpRightIcon size={11} />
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

  // ── Universal Skills View ───────────────────────────────────────────────────
  if (vaultSelection.kind === "skills") {
    const filteredSkills = skills.filter(
      (s) =>
        !q ||
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.instructions.toLowerCase().includes(q)
    );
    const enabledSkillsCount = skills.filter((s) => s.enabled).length;

    return (
      <div className="vault-page">
        <header className="vault-topbar">
          <div className="vault-topbar-inner">
            <div className="vault-topbar-left">
              <div className="vault-topbar-icon is-skills">
                <PuzzleIcon size={20} />
              </div>
              <div className="vault-topbar-text">
                <div className="vault-title-row">
                  <h2 className="vault-heading">{t("vault:skills.heading")}</h2>
                  {skills.length > 0 && (
                    <span className="vault-stat-chip">
                      {t("vault:skills.statsChip", {
                        enabled: enabledSkillsCount,
                        total: skills.length,
                      })}
                    </span>
                  )}
                </div>
                <div className="vault-subtitle">{t("vault:skills.subtitle")}</div>
              </div>
            </div>
            <button
              type="button"
              className="btn btn-primary vault-cta-btn"
              onClick={() => openModal({ type: "skill", existing: null })}
            >
              <PlusIcon size={14} />
              <span>{t("vault:skills.addBtn")}</span>
            </button>
          </div>
        </header>

        <div className="vault-canvas">
          <div className="vault-canvas-inner">
            {filteredSkills.length === 0 ? (
              <div className={`vault-empty-card ${q ? "is-compact" : ""}`}>
                {!q && (
                  <div className="vault-empty-icon is-skills">
                    <PuzzleIcon size={24} />
                  </div>
                )}
                <h3 className="vault-empty-title">
                  {q ? t("common:search.emptyMatch") : t("vault:skills.emptyTitle")}
                </h3>
                {!q && <p className="vault-empty-desc">{t("vault:skills.empty")}</p>}
                {!q && (
                  <div className="vault-empty-actions">
                    <button
                      type="button"
                      className="btn btn-primary"
                      onClick={() => openModal({ type: "skill", existing: null })}
                    >
                      <PlusIcon size={14} />
                      <span>{t("vault:skills.addBtn")}</span>
                    </button>
                  </div>
                )}
              </div>
            ) : (
              <div className="vault-exp-grid">
                {filteredSkills.map((sk) => (
                  <article
                    key={sk.id}
                    className={`vault-exp-card ${sk.enabled ? "" : "is-disabled"}`}
                  >
                    <div className="vault-exp-head">
                      <div className="vault-exp-title-wrap">
                        <span className="vault-skill-icon-mini">
                          <PuzzleIcon size={13} />
                        </span>
                        <span className="vault-exp-title">{sk.name}</span>
                      </div>
                      <span
                        className={`vault-scope-tag ${sk.enabled ? "is-enabled" : "is-disabled"}`}
                      >
                        {sk.enabled
                          ? t("vault:memories.statusEnabled")
                          : t("vault:memories.statusDisabled")}
                      </span>
                    </div>

                    {sk.description && (
                      <div className="vault-skill-desc">{sk.description}</div>
                    )}
                    {sk.instructions && (
                      <div className="vault-skill-instructions">{sk.instructions}</div>
                    )}

                    <div className="vault-exp-footer">
                      <div className="vault-exp-footer-right">
                        <button
                          type="button"
                          className="vault-action-ghost"
                          onClick={() => void ipc.updateSkill(sk.id, { enabled: !sk.enabled })}
                        >
                          {sk.enabled ? t("vault:memories.disable") : t("vault:memories.enable")}
                        </button>
                        <button
                          type="button"
                          className="vault-action-ghost"
                          onClick={() => openModal({ type: "skill", existing: sk })}
                        >
                          {t("common:actions.edit")}
                        </button>
                        <button
                          type="button"
                          className="vault-action-ghost is-danger"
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
                  </article>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>
    );
  }

  // ── Experiences View (Global or Per-Project) ────────────────────────────────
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
    return m.scope === "global" || m.scope === "agent";
  });

  const enabledApprovedCount = approvedList.filter((m) => m.enabled).length;
  const hasDisabledItems = approvedList.some((m) => !m.enabled);
  const effectiveStatusFilter: StatusFilter = hasDisabledItems ? statusFilter : "all";
  const visibleApprovedList = approvedList.filter((m) => {
    if (effectiveStatusFilter === "enabled") return m.enabled;
    if (effectiveStatusFilter === "disabled") return !m.enabled;
    return true;
  });

  const openCreateMemoryModal = () =>
    openModal({
      type: "memory",
      existing: null,
      prefill: activeProject
        ? { scope: "project", root_workspace_id: activeProject.id }
        : { scope: "global" },
    });

  return (
    <div className="vault-page">
      <header className="vault-topbar">
        <div className="vault-topbar-inner">
          <div className="vault-topbar-left">
            <div className={`vault-topbar-icon ${isProjectView ? "is-project" : "is-global"}`}>
              {isProjectView ? <FolderIcon size={20} /> : <GlobeIcon size={20} />}
            </div>
            <div className="vault-topbar-text">
              <div className="vault-title-row">
                <h2 className="vault-heading">
                  {activeProject
                    ? t("vault:memories.projectHeading", { project: activeProject.name })
                    : t("vault:memories.globalHeading")}
                </h2>
                {pendingList.length > 0 && (
                  <span className="vault-pending-pill">
                    {t("vault:sidebar.pendingBadge", { count: pendingList.length })}
                  </span>
                )}
                {enabledApprovedCount > 0 && (
                  <span className="vault-stat-chip">
                    {isProjectView
                      ? t("vault:memories.projectActiveChip", { count: enabledApprovedCount })
                      : t("vault:memories.globalActiveChip", { count: enabledApprovedCount })}
                  </span>
                )}
                {isProjectView && globalApprovedCount > 0 && (
                  <button
                    type="button"
                    className="vault-stat-chip is-link"
                    onClick={() => setVaultSelection({ kind: "global" })}
                  >
                    <span>
                      {t("vault:memories.inheritedGlobalChip", { count: globalApprovedCount })}
                    </span>
                    <ChevronRightIcon size={11} />
                  </button>
                )}
              </div>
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
          </div>

          <button
            type="button"
            className="btn btn-primary vault-cta-btn"
            onClick={openCreateMemoryModal}
          >
            <PlusIcon size={14} />
            <span>
              {activeProject ? t("vault:memories.addProjectBtn") : t("vault:memories.addBtn")}
            </span>
          </button>
        </div>
      </header>

      <div className="vault-canvas">
        <div className="vault-canvas-inner">
          {!isProjectView && totalProjectPending > 0 && (
            <div className="vault-pending-banner">
              <div className="vault-pending-banner-main">
                <span className="vault-pending-dot" aria-hidden="true" />
                <span className="vault-pending-banner-text">
                  {t("vault:memories.pendingBannerText", { count: totalProjectPending })}
                </span>
              </div>
              <div className="vault-pending-banner-links">
                {projectPendingSummaries.map((item) => (
                  <button
                    key={item.rootId}
                    type="button"
                    className="vault-pending-jump-btn"
                    onClick={() =>
                      setVaultSelection({ kind: "project", rootWorkspaceId: item.rootId })
                    }
                  >
                    <span>
                      {t("vault:memories.pendingJumpChip", {
                        project: item.name,
                        count: item.count,
                      })}
                    </span>
                    <ChevronRightIcon size={11} />
                  </button>
                ))}
              </div>
            </div>
          )}

          {pendingList.length > 0 && (
            <section className="vault-section">
              <div className="vault-section-head">
                <div className="vault-section-title-row">
                  <span className="vault-pending-dot" aria-hidden="true" />
                  <h3 className="vault-section-title">
                    {t("vault:memories.pendingSectionTitle")}
                  </h3>
                  <span className="vault-pending-pill">{pendingList.length}</span>
                </div>
                <span className="vault-section-hint">
                  {t("vault:memories.pendingSectionHint")}
                </span>
              </div>

              <div className="vault-exp-grid">
                {pendingList.map((m) => {
                  const isBusy = busyId === m.id;
                  const targetRoot =
                    activeProject?.id || m.root_workspace_id || rootProjects[0]?.id || "";
                  return (
                    <article key={m.id} className="vault-exp-card is-pending">
                      <div className="vault-exp-head">
                        <span className="vault-exp-title">{m.title}</span>
                        <div className="vault-card-tags">
                          {renderSourceKindTag(m)}
                          {m.evidence_count > 1 && (
                            <span className="vault-evidence-badge">
                              {t("vault:memories.evidenceCount", { count: m.evidence_count })}
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="vault-exp-body">{m.content}</div>

                      <div className="vault-meta-row">
                        {renderSourceAnchor(m)}
                        <span className="vault-time-text">{formatTimestamp(m.updated_at)}</span>
                      </div>

                      <div className="vault-exp-footer">
                        <div className="vault-exp-footer-left">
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
                        </div>
                        <div className="vault-exp-footer-right">
                          <button
                            type="button"
                            className="vault-action-ghost is-danger"
                            disabled={isBusy}
                            onClick={() => void handleReview(m, "dismiss")}
                          >
                            {t("vault:memories.dismissBtn")}
                          </button>
                        </div>
                      </div>
                    </article>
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
                <span className="vault-section-count">{approvedList.length}</span>
              </div>

              {hasDisabledItems && (
                <div className="vault-filter-pills">
                  {(["all", "enabled", "disabled"] as StatusFilter[]).map((key) => (
                    <button
                      key={key}
                      type="button"
                      className={`vault-filter-pill ${effectiveStatusFilter === key ? "active" : ""}`}
                      onClick={() => setStatusFilter(key)}
                    >
                      {key === "all"
                        ? t("vault:memories.filterAll")
                        : key === "enabled"
                          ? t("vault:memories.filterEnabled")
                          : t("vault:memories.filterDisabled")}
                    </button>
                  ))}
                </div>
              )}
            </div>

            {visibleApprovedList.length === 0 ? (
              <div
                className={`vault-empty-card ${
                  pendingList.length > 0 || q ? "is-compact" : ""
                }`}
              >
                {!q && pendingList.length === 0 && (
                  <div className={`vault-empty-icon ${isProjectView ? "is-project" : "is-global"}`}>
                    {isProjectView ? <FolderIcon size={24} /> : <GlobeIcon size={24} />}
                  </div>
                )}
                <h4 className="vault-empty-title">
                  {q
                    ? t("common:search.emptyMatch")
                    : isProjectView
                      ? t("vault:memories.emptyProjectTitle")
                      : t("vault:memories.emptyTitle")}
                </h4>
                {!q && (
                  <p className="vault-empty-desc">
                    {isProjectView
                      ? t("vault:memories.emptyProject")
                      : t("vault:memories.empty")}
                  </p>
                )}
                {!q && pendingList.length === 0 && (
                  <>
                    <div className="vault-empty-actions">
                      <button
                        type="button"
                        className="btn btn-primary"
                        onClick={openCreateMemoryModal}
                      >
                        <PlusIcon size={14} />
                        <span>
                          {activeProject
                            ? t("vault:memories.addProjectBtn")
                            : t("vault:memories.addBtn")}
                        </span>
                      </button>
                    </div>
                    <div className="vault-flow-steps" aria-hidden="true">
                      <span className="vault-flow-step">
                        <span className="vault-flow-step-num">1</span>
                        <span>{t("vault:memories.flowStep1")}</span>
                      </span>
                      <span className="vault-flow-arrow">→</span>
                      <span className="vault-flow-step">
                        <span className="vault-flow-step-num">2</span>
                        <span>{t("vault:memories.flowStep2")}</span>
                      </span>
                      <span className="vault-flow-arrow">→</span>
                      <span className="vault-flow-step">
                        <span className="vault-flow-step-num">3</span>
                        <span>{t("vault:memories.flowStep3")}</span>
                      </span>
                    </div>
                  </>
                )}
              </div>
            ) : (
              <div className="vault-exp-grid">
                {visibleApprovedList.map((m) => {
                  const owner = m.agent_id ? agents.find((a) => a.id === m.agent_id)?.name : "";
                  const originProject = m.root_workspace_id
                    ? rootById.get(m.root_workspace_id)
                    : null;
                  const isBusy = busyId === m.id;
                  return (
                    <article
                      key={m.id}
                      className={`vault-exp-card ${m.enabled ? "" : "is-disabled"}`}
                    >
                      <div className="vault-exp-head">
                        <div className="vault-exp-title-wrap">
                          <span
                            className={`vault-status-dot ${m.enabled ? "" : "is-off"}`}
                            title={
                              m.enabled
                                ? t("vault:memories.statusEnabled")
                                : t("vault:memories.statusDisabled")
                            }
                          />
                          <span className="vault-exp-title">{m.title}</span>
                        </div>
                        <div className="vault-card-tags">
                          {m.evidence_count > 1 && (
                            <span className="vault-evidence-badge">
                              {t("vault:memories.evidenceCount", { count: m.evidence_count })}
                            </span>
                          )}
                          {!m.enabled && (
                            <span className="vault-scope-tag is-disabled">
                              {t("vault:memories.statusDisabled")}
                            </span>
                          )}
                          <span
                            className={`vault-scope-tag ${m.scope === "global" ? "is-global" : ""}`}
                          >
                            {m.scope === "global"
                              ? t("vault:memories.globalTag")
                              : m.scope === "project"
                                ? t("vault:memories.projectTag")
                                : t("vault:memories.agentTag", { name: owner || "" })}
                          </span>
                        </div>
                      </div>

                      <div className="vault-exp-body">{m.content}</div>

                      <div className="vault-meta-row">
                        {renderSourceAnchor(m)}
                        <span className="vault-time-text">{formatTimestamp(m.updated_at)}</span>
                      </div>

                      <div className="vault-exp-footer">
                        <div className="vault-exp-footer-left">
                          {m.scope === "project" && (
                            <button
                              type="button"
                              className="vault-action-ghost is-primary-soft"
                              disabled={isBusy}
                              onClick={() => void handleReview(m, "approve_global")}
                            >
                              {t("vault:memories.switchToGlobalBtn")}
                            </button>
                          )}
                          {m.scope === "global" && originProject && (
                            <button
                              type="button"
                              className="vault-action-ghost is-primary-soft"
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
                        </div>
                        <div className="vault-exp-footer-right">
                          <button
                            type="button"
                            className="vault-action-ghost"
                            onClick={() => void ipc.updateMemory(m.id, { enabled: !m.enabled })}
                          >
                            {m.enabled ? t("vault:memories.disable") : t("vault:memories.enable")}
                          </button>
                          <button
                            type="button"
                            className="vault-action-ghost"
                            onClick={() => openModal({ type: "memory", existing: m })}
                          >
                            {t("common:actions.edit")}
                          </button>
                          <button
                            type="button"
                            className="vault-action-ghost is-danger"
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
                    </article>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
};
