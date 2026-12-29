import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { TasksColumnFilter, TasksViewMode } from "@/app/store/types";
import type {
  ProjectedDraftCard,
  ProjectedTaskCard,
  TaskColumnKey,
  TaskProjectionSummary,
} from "@/features/work/taskProjection";
import { AgentAvatar } from "@/shared/ui/Avatar";
import {
  BoltIcon,
  FileTextIcon,
  KanbanBoardIcon,
  ListRowsIcon,
  SearchIcon,
} from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";
import { formatTimestamp } from "@/shared/utils/formatters";

interface TaskKanbanBoardProps {
  projection: TaskProjectionSummary;
  viewMode: TasksViewMode;
  columnFilter: TasksColumnFilter;
  workspaceFilter: string | null;
  searchQuery: string;
  onChangeViewMode: (mode: TasksViewMode) => void;
  onChangeColumnFilter: (col: TasksColumnFilter) => void;
  onChangeWorkspaceFilter: (wsId: string | null) => void;
  onChangeSearchQuery: (q: string) => void;
  onSelectOrder: (orderId: string) => void;
}

const COLUMNS = [
  {
    key: "draft" as TaskColumnKey,
    titleKey: "work:board.colDraft" as const,
    emptyKey: "work:board.emptyDraft" as const,
    dotClass: "is-draft",
  },
  {
    key: "queued" as TaskColumnKey,
    titleKey: "work:board.colQueued" as const,
    emptyKey: "work:board.emptyQueued" as const,
    dotClass: "is-queued",
  },
  {
    key: "needs_me" as TaskColumnKey,
    titleKey: "work:board.colNeedsMe" as const,
    emptyKey: "work:board.emptyNeedsMe" as const,
    dotClass: "is-needs_me",
  },
  {
    key: "running" as TaskColumnKey,
    titleKey: "work:board.colRunning" as const,
    emptyKey: "work:board.emptyRunning" as const,
    dotClass: "is-running",
  },
  {
    key: "blocked" as TaskColumnKey,
    titleKey: "work:board.colBlocked" as const,
    emptyKey: "work:board.emptyBlocked" as const,
    dotClass: "is-blocked",
  },
  {
    key: "done" as TaskColumnKey,
    titleKey: "work:board.colDone" as const,
    emptyKey: "work:board.emptyDone" as const,
    dotClass: "is-done",
  },
] as const;

/**
 * 01-A Canonical 6-State Task Progress Kanban & Grouped List View
 * (`草稿 / 待执行 / 待回应 / 执行中 / 已阻塞 / 已完成`).
 */
export const TaskKanbanBoard: React.FC<TaskKanbanBoardProps> = ({
  projection,
  viewMode,
  columnFilter,
  workspaceFilter,
  searchQuery,
  onChangeViewMode,
  onChangeColumnFilter,
  onChangeWorkspaceFilter,
  onChangeSearchQuery,
  onSelectOrder,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const openModal = useAppStore((s) => s.openModal);

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const projectOptions = useMemo(
    () => [
      { value: "__all__", label: t("work:board.allProjectsOption") },
      ...rootWorkspaces.map((ws) => ({ value: ws.id, label: ws.name })),
    ],
    [rootWorkspaces, t]
  );

  const filteredDrafts = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return projection.drafts.filter((item) => {
      if (workspaceFilter && item.workspaceId !== workspaceFilter) return false;
      if (!q) return true;
      return (
        item.saved.draft.title.toLowerCase().includes(q) ||
        item.saved.draft.rawInput.toLowerCase().includes(q) ||
        item.workspaceName.toLowerCase().includes(q) ||
        item.assignees.some((a) => a.name.toLowerCase().includes(q))
      );
    });
  }, [projection.drafts, workspaceFilter, searchQuery]);

  const filteredByColumn = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const matchCard = (card: ProjectedTaskCard): boolean => {
      if (workspaceFilter && card.workspaceId !== workspaceFilter) return false;
      if (!q) return true;
      return (
        card.order.title.toLowerCase().includes(q) ||
        card.order.brief.toLowerCase().includes(q) ||
        card.workspaceName.toLowerCase().includes(q) ||
        (card.sourceRoomName || "").toLowerCase().includes(q) ||
        card.assignees.some((a) => a.name.toLowerCase().includes(q))
      );
    };
    return {
      queued: projection.byColumn.queued.filter(matchCard),
      needs_me: projection.byColumn.needs_me.filter(matchCard),
      running: projection.byColumn.running.filter(matchCard),
      blocked: projection.byColumn.blocked.filter(matchCard),
      done: projection.byColumn.done.filter(matchCard),
    };
  }, [projection.byColumn, workspaceFilter, searchQuery]);

  const visibleColumns =
    columnFilter === "all" ? COLUMNS : COLUMNS.filter((c) => c.key === columnFilter);

  const openDraftEditor = (draftId: string) => {
    openModal({
      type: "createWorkOrder",
      prefill: { draftId },
    });
  };

  const renderStatusPill = (card: ProjectedTaskCard) => {
    if (card.pendingCount > 0) {
      return (
        <span className="tk-status-tag is-attention">
          {card.pendingCount > 1
            ? t("common:interaction.floatingBadgeCount", { count: card.pendingCount })
            : t("common:interaction.floatingBadge")}
        </span>
      );
    }
    if (card.order.status === "failed") {
      return <span className="tk-status-tag is-blocked">{t("work:board.badgeBlocked")}</span>;
    }
    if (card.order.status === "awaiting_review" || card.order.status === "awaiting_rework") {
      return (
        <span className="tk-status-tag is-blocked">
          {String(
            t(`work:status.${card.order.status}` as never, {
              defaultValue: card.order.status,
            } as never)
          )}
        </span>
      );
    }
    if (card.order.status === "ready_to_deliver") {
      return <span className="tk-status-tag is-ready">{t("work:board.badgeReady")}</span>;
    }
    if (card.order.status === "awaiting_stage_gate") {
      return <span className="tk-status-tag is-attention">{t("work:board.badgeNeedsMe")}</span>;
    }
    if (card.order.status === "pending_approval" || card.order.status === "paused") {
      return <span className="tk-status-tag is-queued">{t("work:board.badgeQueued")}</span>;
    }
    if (card.order.status === "running") {
      return (
        <span className="tk-status-tag is-running">
          <BoltIcon size={10} />
          <span>{t("work:board.badgeRunning")}</span>
        </span>
      );
    }
    return <span className="tk-status-tag is-done">{t("work:board.badgeDone")}</span>;
  };

  const renderDraftCard = (item: ProjectedDraftCard) => (
    <article
      key={item.id}
      className="tk-card is-draft"
      onClick={() => openDraftEditor(item.id)}
    >
      <div className="tk-card-top">
        <h3 className="tk-card-title" title={item.saved.draft.title}>
          {item.saved.draft.title}
        </h3>
        <span className="tk-status-tag is-draft">{t("work:board.badgeDraft")}</span>
      </div>

      <div className="tk-card-progress-row">
        {item.totalStages > 0 && (
          <span className="tk-card-stage-chip is-draft">
            {t("work:create.stagesCount", { count: item.totalStages })}
          </span>
        )}
        <span className="tk-card-project" title={item.workspaceName}>
          {item.workspaceName}
        </span>
        {item.firstStageTitle && (
          <span className="tk-card-stage-name">· {item.firstStageTitle}</span>
        )}
      </div>

      <div className="tk-card-foot">
        <div className="tk-card-foot-left">
          {item.assignees.length > 0 && (
            <div className="tk-avatar-stack">
              {item.assignees.slice(0, 3).map((ag) => (
                <AgentAvatar key={ag.id} emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
              ))}
              {item.assignees.length > 3 && (
                <span className="tk-avatar-more">+{item.assignees.length - 3}</span>
              )}
            </div>
          )}
          <span className="tk-card-meta-chip">{t("work:board.draftCardHint")}</span>
        </div>

        <span className="tk-card-time">{formatTimestamp(item.saved.updatedAt)}</span>
      </div>
    </article>
  );

  const renderKanbanCard = (card: ProjectedTaskCard) => {
    const progressPct =
      card.totalUnits > 0
        ? Math.min(100, Math.round((card.completedUnits / card.totalUnits) * 100))
        : 0;
    const isRunning = card.order.status === "running";
    const cardToneClass =
      card.urgency === "blocked"
        ? "is-blocked"
        : card.urgency === "attention"
          ? "is-attention"
          : card.urgency === "ready"
            ? "is-ready"
            : "";

    return (
      <article
        key={card.order.id}
        className={`tk-card ${cardToneClass}`}
        onClick={() => onSelectOrder(card.order.id)}
      >
        <div className="tk-card-top">
          <h3 className="tk-card-title" title={card.order.title}>
            {card.order.title}
          </h3>
          {renderStatusPill(card)}
        </div>

        <div className="tk-card-progress-row">
          {card.totalUnits > 0 && card.column !== "done" && (
            <span className="tk-card-stage-chip">
              {card.totalStages > 1
                ? t("work:board.stageProgressShort", {
                    done: card.completedStages,
                    total: card.totalStages,
                  })
                : t("work:board.unitProgressShort", {
                    done: card.completedUnits,
                    total: card.totalUnits,
                  })}
            </span>
          )}
          <span className="tk-card-project" title={card.workspaceName}>
            {card.workspaceName}
          </span>
          {card.activeStageTitle && card.column !== "done" && (
            <span className="tk-card-stage-name">· {card.activeStageTitle}</span>
          )}
        </div>

        {isRunning && card.totalUnits > 0 && (
          <div className="tk-card-bar-track" aria-hidden="true">
            <div
              className="tk-card-bar-fill"
              style={{ width: `${Math.max(12, progressPct)}%` }}
            />
          </div>
        )}

        <div className="tk-card-foot">
          <div className="tk-card-foot-left">
            {card.assignees.length > 0 && (
              <div className="tk-avatar-stack">
                {card.assignees.slice(0, 3).map((ag) => (
                  <AgentAvatar key={ag.id} emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
                ))}
                {card.assignees.length > 3 && (
                  <span className="tk-avatar-more">+{card.assignees.length - 3}</span>
                )}
              </div>
            )}
            {card.artifactCount > 0 && (
              <span className="tk-card-artifact-chip">
                <FileTextIcon size={11} />
                <span>{card.artifactCount}</span>
              </span>
            )}
          </div>

          <span
            className={`tk-card-time ${
              card.urgency === "blocked"
                ? "is-danger"
                : card.urgency === "attention"
                  ? "is-warn"
                  : ""
            }`}
          >
            {formatTimestamp(card.order.updated_at)}
          </span>
        </div>
      </article>
    );
  };

  const getColumnCount = (key: TaskColumnKey): number =>
    key === "draft" ? filteredDrafts.length : filteredByColumn[key].length;

  return (
    <div className="tk-stage one-view-enter">
      <header className="tk-topbar" data-tauri-drag-region>
        <div className="tk-topbar-left">
          <div className="tk-title-group">
            <h1>{t("work:board.title")}</h1>
          </div>

          {columnFilter !== "all" && (
            <button
              type="button"
              className="tk-active-filter-chip"
              onClick={() => onChangeColumnFilter("all")}
            >
              <span>
                {t(
                  COLUMNS.find((c) => c.key === columnFilter)?.titleKey ||
                    "work:board.navAllBoard"
                )}
              </span>
              <span aria-hidden="true">×</span>
            </button>
          )}
        </div>

        <div className="tk-topbar-right">
          <Select
            size="sm"
            value={workspaceFilter || "__all__"}
            onChange={(v) => onChangeWorkspaceFilter(v === "__all__" ? null : v)}
            options={projectOptions}
            style={{ width: 134, height: 30, flexShrink: 0 }}
          />

          <div className="tk-search-box">
            <SearchIcon size={13.5} className="tk-search-ico" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => onChangeSearchQuery(e.target.value)}
              placeholder={t("work:board.searchPlaceholder")}
            />
          </div>

          <div className="tk-view-switch" role="tablist" aria-label={t("work:board.viewSwitchLabel")}>
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "board"}
              className={`tk-view-switch-btn ${viewMode === "board" ? "active" : ""}`}
              title={t("work:board.modeBoard")}
              onClick={() => onChangeViewMode("board")}
            >
              <KanbanBoardIcon size={13.5} />
              <span>{t("work:board.modeBoard")}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "list"}
              className={`tk-view-switch-btn ${viewMode === "list" ? "active" : ""}`}
              title={t("work:board.modeList")}
              onClick={() => onChangeViewMode("list")}
            >
              <ListRowsIcon size={13.5} />
              <span>{t("work:board.modeList")}</span>
            </button>
          </div>

          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() =>
              openModal({
                type: "createWorkOrder",
                prefill: workspaceFilter ? { rootWorkspaceId: workspaceFilter } : undefined,
              })
            }
          >
            + {t("work:board.newTaskBtn")}
          </button>
        </div>
      </header>

      {viewMode === "board" ? (
        <div className="tk-board-scroll">
          <div
            className={`tk-board-grid ${
              visibleColumns.length === 1 ? "is-single-col" : ""
            }`}
          >
            {visibleColumns.map((col) => {
              const count = getColumnCount(col.key);
              return (
                <section key={col.key} className="tk-col">
                  <div className="tk-col-head">
                    <div className="tk-col-head-left">
                      <span className={`tk-nav-dot ${col.dotClass}`} aria-hidden="true" />
                      <h2>{t(col.titleKey)}</h2>
                      <span className="tk-col-count">{count}</span>
                    </div>
                  </div>

                  <div className="tk-col-cards">
                    {count === 0 ? (
                      <div className="tk-col-empty">{t(col.emptyKey)}</div>
                    ) : col.key === "draft" ? (
                      filteredDrafts.map(renderDraftCard)
                    ) : (
                      filteredByColumn[col.key].map(renderKanbanCard)
                    )}
                  </div>
                </section>
              );
            })}
          </div>
        </div>
      ) : (
        <div className="tk-list-scroll">
          <div className="tk-list-inner">
            {visibleColumns.every((col) => getColumnCount(col.key) === 0) ? (
              <div className="tk-empty-state">
                <h3>{t("work:hub.emptyTitle")}</h3>
                <p>{t("work:hub.emptyDesc")}</p>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => openModal({ type: "createWorkOrder" })}
                >
                  + {t("work:board.newTaskBtn")}
                </button>
              </div>
            ) : (
              visibleColumns.map((col) => {
                const count = getColumnCount(col.key);
                if (count === 0) return null;
                return (
                  <section key={col.key} className="tk-list-group">
                    <div className="tk-list-group-head">
                      <span className={`tk-nav-dot ${col.dotClass}`} aria-hidden="true" />
                      <h2>{t(col.titleKey)}</h2>
                      <span className="tk-col-count">{count}</span>
                    </div>
                    <div className="tk-list-rows">
                      {col.key === "draft"
                        ? filteredDrafts.map((item) => (
                            <button
                              key={item.id}
                              type="button"
                              className="tk-list-row"
                              onClick={() => openDraftEditor(item.id)}
                            >
                              <span className="tk-list-row-status">
                                <span className="tk-status-tag is-draft">
                                  {t("work:board.badgeDraft")}
                                </span>
                              </span>
                              <span className="tk-list-row-title">{item.saved.draft.title}</span>
                              <span className="tk-list-row-project">{item.workspaceName}</span>
                              <span className="tk-list-row-progress">
                                {item.totalStages > 0 ? `${item.totalStages}` : "—"}
                              </span>
                              <span className="tk-list-row-avatars">
                                {item.assignees.slice(0, 3).map((ag) => (
                                  <AgentAvatar
                                    key={ag.id}
                                    emoji={ag.avatar_emoji}
                                    color={ag.avatar_color}
                                    size="sm"
                                  />
                                ))}
                              </span>
                              <span className="tk-list-row-time">
                                {formatTimestamp(item.saved.updatedAt)}
                              </span>
                            </button>
                          ))
                        : filteredByColumn[col.key].map((card) => (
                            <button
                              key={card.order.id}
                              type="button"
                              className="tk-list-row"
                              onClick={() => onSelectOrder(card.order.id)}
                            >
                              <span className="tk-list-row-status">{renderStatusPill(card)}</span>
                              <span className="tk-list-row-title">{card.order.title}</span>
                              <span className="tk-list-row-project">{card.workspaceName}</span>
                              <span className="tk-list-row-progress">
                                {card.totalUnits > 0
                                  ? `${card.completedUnits}/${card.totalUnits}`
                                  : "—"}
                              </span>
                              <span className="tk-list-row-avatars">
                                {card.assignees.slice(0, 3).map((ag) => (
                                  <AgentAvatar
                                    key={ag.id}
                                    emoji={ag.avatar_emoji}
                                    color={ag.avatar_color}
                                    size="sm"
                                  />
                                ))}
                              </span>
                              <span className="tk-list-row-time">
                                {formatTimestamp(card.order.updated_at)}
                              </span>
                            </button>
                          ))}
                    </div>
                  </section>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
};
