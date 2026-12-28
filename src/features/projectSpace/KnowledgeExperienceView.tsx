import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Memory, MemoryReviewAction } from "@/shared/types/domain";
import { ArrowUpRightIcon, BookOpenIcon, SearchIcon } from "@/shared/ui/Icons";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";
import { formatTimestamp } from "@/shared/utils/formatters";

type ExpFilter = "pending" | "all" | "project" | "global" | "agent";

/**
 * 06-C · Agent Experience Library integrated directly inside Knowledge (`features/projectSpace/`).
 * Consolidates pending review candidates and approved reusable lessons without cross-feature imports.
 */
export const KnowledgeExperienceView: React.FC = () => {
  const { t } = useTranslation(["projectSpace", "vault", "common"]);
  const memories = useAppStore((s) => s.memories);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const rooms = useAppStore((s) => s.rooms);
  const rootFilter = useAppStore((s) => s.knowledgeExpRootFilter);

  const setKnowledgeSubView = useAppStore((s) => s.setKnowledgeSubView);
  const openModal = useAppStore((s) => s.openModal);
  const setTab = useAppStore((s) => s.setTab);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const toast = useAppStore((s) => s.toast);

  const pendingList = useMemo(
    () =>
      memories
        .filter((m) => m.status === "pending")
        .sort((a, b) => b.updated_at - a.updated_at),
    [memories]
  );

  const approvedList = useMemo(
    () =>
      memories
        .filter((m) => m.status === "approved")
        .sort((a, b) => b.updated_at - a.updated_at),
    [memories]
  );

  const [filter, setFilter] = useState<ExpFilter>(() =>
    pendingList.length > 0 && !rootFilter ? "pending" : rootFilter ? "project" : "all"
  );
  const [query, setQuery] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);

  const rootById = useMemo(
    () => new Map(workspaces.filter((w) => !w.parent_id).map((w) => [w.id, w.name])),
    [workspaces]
  );
  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a.name])), [agents]);
  const roomById = useMemo(() => new Map(rooms.map((r) => [r.id, r.name])), [rooms]);

  const counts = useMemo(
    () => ({
      pending: pendingList.length,
      all: approvedList.length,
      project: approvedList.filter((m) => m.scope === "project").length,
      global: approvedList.filter((m) => m.scope === "global").length,
      agent: approvedList.filter((m) => m.scope === "agent").length,
    }),
    [pendingList, approvedList]
  );

  const visibleItems = useMemo(() => {
    const base =
      filter === "pending"
        ? pendingList
        : filter === "all"
          ? approvedList
          : approvedList.filter((m) => m.scope === filter);
    const byRoot =
      rootFilter && filter === "project"
        ? base.filter((m) => m.root_workspace_id === rootFilter)
        : base;
    const q = query.trim().toLowerCase();
    if (!q) return byRoot;
    return byRoot.filter(
      (m) =>
        m.title.toLowerCase().includes(q) ||
        m.content.toLowerCase().includes(q) ||
        m.tags.some((tg) => tg.toLowerCase().includes(q))
    );
  }, [filter, pendingList, approvedList, rootFilter, query]);

  const handleReview = async (
    mem: Memory,
    action: MemoryReviewAction,
    targetRootId?: string | null
  ) => {
    if (busyId) return;
    setBusyId(mem.id);
    try {
      await ipc.reviewMemory(mem.id, action, targetRootId);
      if (action === "approve_agent") {
        toast(
          t("vault:memories.approvedAgentToast", {
            name: (mem.agent_id && agentById.get(mem.agent_id)) || "",
          })
        );
      } else if (action === "approve_project") {
        toast(t("vault:memories.approvedProjectToast"));
      } else if (action === "approve_global") {
        toast(t("vault:memories.approvedGlobalToast"));
      } else {
        toast(t("vault:memories.dismissedToast"));
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleToggleEnabled = async (mem: Memory, enabled: boolean) => {
    if (busyId) return;
    setBusyId(mem.id);
    try {
      await ipc.updateMemory(mem.id, { enabled });
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = (mem: Memory) => {
    openModal({
      type: "confirm",
      title: t("common:actions.delete"),
      message: t("projectSpace:knowledgeHub.expDeleteConfirm", { title: mem.title }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        try {
          await ipc.deleteMemory(mem.id);
        } catch (e) {
          toast((e as Error).message);
        }
      },
    });
  };

  const renderScopeLabel = (mem: Memory): string => {
    if (mem.scope === "project") {
      const wsName = rootById.get(mem.root_workspace_id);
      return wsName || t("projectSpace:knowledgeHub.expScopeProject");
    }
    if (mem.scope === "agent") {
      const agName = mem.agent_id ? agentById.get(mem.agent_id) : "";
      return agName || t("projectSpace:knowledgeHub.expScopeAgent");
    }
    return t("projectSpace:knowledgeHub.expScopeGlobal");
  };

  return (
    <div className="kb-exp-stage">
      <div className="kb-exp-inner">
        <header className="kb-exp-header" data-tauri-drag-region>
          <div className="kb-exp-title-block">
            <div className="kb-hub-switcher">
              <button
                type="button"
                className="kb-hub-tab"
                onClick={() => setKnowledgeSubView("docs", null)}
              >
                <BookOpenIcon size={15} />
                <span>{t("projectSpace:knowledgeHub.tabDocs")}</span>
              </button>
              <button type="button" className="kb-hub-tab active">
                <span>{t("projectSpace:knowledgeHub.tabExperiences")}</span>
                {counts.pending > 0 && (
                  <span className="kb-pending-pill">
                    {t("projectSpace:knowledgeHub.pendingBadge", { count: counts.pending })}
                  </span>
                )}
              </button>
            </div>
            <p className="kb-exp-subtitle">{t("projectSpace:knowledgeHub.expSubtitle")}</p>
          </div>

          <div className="kb-exp-actions">
            <div className="apps-search-box">
              <SearchIcon size={14} className="apps-search-ico" />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("projectSpace:knowledgeHub.expSearchPlaceholder")}
              />
            </div>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() =>
                openModal({
                  type: "memory",
                  existing: null,
                  prefill: rootFilter
                    ? { scope: "project", root_workspace_id: rootFilter }
                    : undefined,
                })
              }
            >
              {t("projectSpace:knowledgeHub.expNewBtn")}
            </button>
          </div>
        </header>

        <nav className="apps-underline-tabs" aria-label={t("projectSpace:knowledgeHub.tabExperiences")}>
          {(
            [
              ["pending", t("projectSpace:knowledgeHub.expFilterPending", { count: counts.pending })],
              ["all", t("projectSpace:knowledgeHub.expFilterAll", { count: counts.all })],
              ["project", t("projectSpace:knowledgeHub.expFilterProject", { count: counts.project })],
              ["global", t("projectSpace:knowledgeHub.expFilterGlobal", { count: counts.global })],
              ["agent", t("projectSpace:knowledgeHub.expFilterAgent", { count: counts.agent })],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className={`apps-tab-btn ${filter === id ? "active" : ""}`}
              onClick={() => setFilter(id)}
            >
              {label}
            </button>
          ))}
        </nav>

        {visibleItems.length === 0 ? (
          <div className="apps-empty-box">
            <h3>
              {filter === "pending"
                ? t("projectSpace:knowledgeHub.expEmptyPending")
                : t("projectSpace:knowledgeHub.expEmptyApproved")}
            </h3>
          </div>
        ) : (
          <div className="kb-exp-list">
            {visibleItems.map((mem) => {
              const ref = mem.evidence_refs[mem.evidence_refs.length - 1];
              const srcRoomId = ref?.room_id || mem.source_room_id || "";
              const srcMsgId = ref?.msg_id ?? mem.source_msg_id ?? null;
              const srcRoomName = ref?.room_name || (srcRoomId ? roomById.get(srcRoomId) : "") || "";
              const isBusy = busyId === mem.id;

              return (
                <article
                  key={mem.id}
                  className={`kb-exp-card ${mem.status === "pending" ? "is-pending" : ""}`}
                >
                  <div className="kb-exp-card-head">
                    <div className="kb-exp-card-title-wrap">
                      <h3>{mem.title}</h3>
                      <span className="apps-pill-neutral">{renderScopeLabel(mem)}</span>
                      {mem.evidence_count > 1 && (
                        <span className="apps-pill-subtle">×{mem.evidence_count}</span>
                      )}
                    </div>

                    {mem.status === "approved" && (
                      <ToggleSwitch
                        checked={mem.enabled}
                        disabled={isBusy}
                        onChange={(next) => void handleToggleEnabled(mem, next)}
                      />
                    )}
                  </div>

                  <p className="kb-exp-card-content">{mem.content}</p>

                  <div className="kb-exp-card-foot">
                    <div className="kb-exp-card-meta">
                      <span>{formatTimestamp(mem.updated_at)}</span>
                      {srcRoomId && srcMsgId && srcMsgId > 0 && (
                        <button
                          type="button"
                          className="kb-exp-source-btn"
                          onClick={() => {
                            setTab("messages");
                            void jumpToMessage(srcRoomId, srcMsgId);
                          }}
                        >
                          <span>{srcRoomName || srcRoomId}</span>
                          <ArrowUpRightIcon size={11} />
                        </button>
                      )}
                    </div>

                    <div className="kb-exp-card-ops">
                      {mem.status === "pending" ? (
                        <>
                          {mem.agent_id && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={isBusy}
                              onClick={() => void handleReview(mem, "approve_agent")}
                            >
                              {t("vault:memories.approveAgentBtn", {
                                name: (mem.agent_id && agentById.get(mem.agent_id)) || "",
                              })}
                            </button>
                          )}
                          {mem.root_workspace_id && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={isBusy}
                              onClick={() =>
                                void handleReview(mem, "approve_project", mem.root_workspace_id)
                              }
                            >
                              {t("vault:memories.approveProjectBtn")}
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn btn-sm btn-primary"
                            disabled={isBusy}
                            onClick={() => void handleReview(mem, "approve_global")}
                          >
                            {t("vault:memories.approveGlobalBtn")}
                          </button>
                          <button
                            type="button"
                            className="apps-link-btn is-danger"
                            disabled={isBusy}
                            onClick={() => void handleReview(mem, "dismiss")}
                          >
                            {t("vault:memories.dismissBtn")}
                          </button>
                        </>
                      ) : (
                        <>
                          <button
                            type="button"
                            className="apps-link-btn"
                            onClick={() => openModal({ type: "memory", existing: mem })}
                          >
                            {t("common:actions.edit")}
                          </button>
                          <button
                            type="button"
                            className="apps-link-btn is-danger"
                            onClick={() => handleDelete(mem)}
                          >
                            {t("common:actions.delete")}
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
