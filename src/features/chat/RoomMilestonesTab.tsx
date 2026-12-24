import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { AgentJournal, Room, RoomMilestone } from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";

interface RoomMilestonesTabProps {
  room: Room;
  milestones: RoomMilestone[];
  journals: AgentJournal[];
  loading: boolean;
  onRefresh: () => Promise<void>;
  onJumpToRange: (msgId: number) => void;
  onViewTaskJournals: (taskId: string) => void;
}

export function journalMatchesTask(j: AgentJournal, task: RoomMilestone): boolean {
  if (Array.isArray(j.milestone_ids) && j.milestone_ids.length > 0) {
    return j.milestone_ids.includes(task.id);
  }
  if (j.milestone_id) {
    return j.milestone_id === task.id;
  }
  return task.seq > 0 && j.milestone_seq === task.seq;
}

function epochToLocalDayKey(epochSecs: number): string {
  if (!epochSecs || epochSecs <= 0) return "";
  const d = new Date(epochSecs * 1000);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export const RoomMilestonesTab: React.FC<RoomMilestonesTabProps> = ({
  room,
  milestones,
  journals,
  loading,
  onRefresh,
  onJumpToRange,
  onViewTaskJournals,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const isDissolved = Boolean(room.dissolved_at);

  const orderedTasks = useMemo(() => {
    const active = milestones
      .filter((m) => m.status === "active")
      .sort((a, b) => b.seq - a.seq);
    const closed = milestones
      .filter((m) => m.status !== "active")
      .sort((a, b) => b.seq - a.seq);
    return [...active, ...closed];
  }, [milestones]);

  const stageReports = useMemo(
    () => journals.filter((j) => j.kind === "stage"),
    [journals]
  );
  const stageCountByTaskId = useMemo(() => {
    const map = new Map<string, number>();
    for (const task of orderedTasks) {
      const count = stageReports.filter((j) => journalMatchesTask(j, task)).length;
      if (count > 0) map.set(task.id, count);
    }
    return map;
  }, [orderedTasks, stageReports]);

  const timelineGroups = useMemo(() => {
    const groups: Array<{ dateKey: string; items: RoomMilestone[] }> = [];
    const byDate = new Map<string, RoomMilestone[]>();
    for (const task of orderedTasks) {
      const ts = task.status === "active" ? task.created_at : task.closed_at || task.created_at;
      const key = epochToLocalDayKey(ts) || formatTimestamp(ts);
      let bucket = byDate.get(key);
      if (!bucket) {
        bucket = [];
        byDate.set(key, bucket);
        groups.push({ dateKey: key, items: bucket });
      }
      bucket.push(task);
    }
    return groups;
  }, [orderedTasks]);

  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const [dateGroupOverrides, setDateGroupOverrides] = useState<Record<string, boolean>>({});
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [editSummary, setEditSummary] = useState("");
  const [savingEdit, setSavingEdit] = useState(false);

  const editTitleIme = useImeInput();

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleDateGroup = (dateKey: string, currentlyOpen: boolean) => {
    setDateGroupOverrides((prev) => ({ ...prev, [dateKey]: !currentlyOpen }));
  };

  const beginEdit = (ms: RoomMilestone) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      next.add(ms.id);
      return next;
    });
    setEditingId(ms.id);
    setEditTitle(ms.title);
    setEditSummary(ms.summary);
  };

  const handleSaveEdit = async (milestoneId: string) => {
    if (savingEdit) return;
    const cleanTitle = editTitle.trim();
    if (!cleanTitle) {
      toast(t("chat:memoryDrawer.milestones.titleRequired"));
      return;
    }
    setSavingEdit(true);
    try {
      await ipc.updateRoomMilestone(milestoneId, {
        title: cleanTitle,
        summary: editSummary.trim(),
      });
      setEditingId(null);
      toast(t("chat:memoryDrawer.milestones.updatedToast"));
      await onRefresh();
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSavingEdit(false);
    }
  };

  const handleDelete = (ms: RoomMilestone) => {
    openModal({
      type: "confirm",
      title: t("chat:memoryDrawer.milestones.deleteTitle"),
      message: t("chat:memoryDrawer.milestones.deleteConfirm", {
        seq: ms.seq,
        title: ms.title,
      }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        await ipc.deleteRoomMilestone(ms.id);
        setExpandedIds((prev) => {
          if (!prev.has(ms.id)) return prev;
          const next = new Set(prev);
          next.delete(ms.id);
          return next;
        });
        toast(t("chat:memoryDrawer.milestones.deletedToast"));
        await onRefresh();
      },
    });
  };

  return (
    <div className="memory-tab-body">
      {loading && orderedTasks.length === 0 ? (
        <div className="memory-empty-state">{t("common:status.loading")}</div>
      ) : orderedTasks.length === 0 ? (
        <div className="memory-empty-state">
          <div className="memory-empty-title">
            {t("chat:memoryDrawer.milestones.emptyTitle")}
          </div>
          <div className="memory-empty-desc">
            {t("chat:memoryDrawer.milestones.emptyDesc")}
          </div>
        </div>
      ) : (
        <div className="journal-timeline">
          {timelineGroups.map((group, groupIndex) => {
            const defaultOpen = groupIndex === 0;
            const dateExpanded = dateGroupOverrides[group.dateKey] ?? defaultOpen;
            return (
            <div key={group.dateKey} className="journal-timeline-group">
              <button
                type="button"
                className="journal-timeline-date-row is-collapsible"
                aria-expanded={dateExpanded}
                onClick={() => toggleDateGroup(group.dateKey, dateExpanded)}
              >
                <span className="journal-timeline-date-pill">
                  <span
                    className={`journal-tl-chevron ${dateExpanded ? "is-open" : ""}`}
                    aria-hidden="true"
                  >
                    <ChevronRightIcon size={11} />
                  </span>
                  <span>{group.dateKey}</span>
                  <span className="journal-timeline-date-count">{group.items.length}</span>
                </span>
                <span className="journal-timeline-date-line" />
              </button>

              {dateExpanded && (
              <div className="journal-timeline-items">
                {group.items.map((ms) => {
                  const isActive = ms.status === "active";
                  const isExpanded = expandedIds.has(ms.id) || editingId === ms.id;
                  const isEditing = editingId === ms.id;
                  const linkedCount = stageCountByTaskId.get(ms.id) || 0;
                  const ts = isActive ? ms.created_at : ms.closed_at || ms.created_at;
                  const rangeLabel =
                    !isActive && ms.start_msg_id > 0 && ms.end_msg_id >= ms.start_msg_id
                      ? `#${ms.start_msg_id} ~ #${ms.end_msg_id}`
                      : !isActive && ms.end_msg_id > 0
                        ? `#${ms.end_msg_id}`
                        : "";
                  const jumpId = ms.start_msg_id > 0 ? ms.start_msg_id : ms.end_msg_id;

                  return (
                    <div
                      key={ms.id}
                      className={`journal-timeline-node ${isActive ? "is-active-task" : ""} ${
                        isExpanded ? "is-expanded" : ""
                      }`}
                    >
                      <span className="journal-timeline-dot" aria-hidden="true" />
                      <div className={`journal-tl-card ${isExpanded ? "is-expanded" : ""}`}>
                        <button
                          type="button"
                          className="journal-tl-trigger"
                          aria-expanded={isExpanded}
                          onClick={() => toggleExpand(ms.id)}
                        >
                          <div className="journal-tl-head">
                            <div className="journal-tl-head-left">
                              {isActive && (
                                <span className="memory-phase-pill">
                                  {t("chat:memoryDrawer.milestones.activeStatus")}
                                </span>
                              )}
                              <span className="milestone-seq-badge">#{ms.seq}</span>
                              <span className="task-tl-title">{ms.title}</span>
                            </div>
                            <div className="journal-tl-head-right">
                              <span className="journal-tl-time">{formatTimestamp(ts)}</span>
                              <span
                                className={`journal-tl-chevron ${isExpanded ? "is-open" : ""}`}
                                aria-hidden="true"
                              >
                                <ChevronRightIcon size={12} />
                              </span>
                            </div>
                          </div>

                          {!isExpanded && (
                            <div className="task-tl-sub">
                              {!isActive && ms.summary.trim() ? (
                                <div className="journal-tl-preview">{ms.summary}</div>
                              ) : (
                                <div className="task-tl-meta-inline">
                                  {isActive && ms.start_msg_id > 0 && (
                                    <span>
                                      {t("chat:memoryDrawer.milestones.startAnchorChip", {
                                        id: ms.start_msg_id,
                                      })}
                                    </span>
                                  )}
                                  {linkedCount > 0 && (
                                    <span className="task-tl-count-hint">
                                      {t("chat:memoryDrawer.milestones.linkedStageReportsShort", {
                                        count: linkedCount,
                                      })}
                                    </span>
                                  )}
                                </div>
                              )}
                            </div>
                          )}
                        </button>

                        {isExpanded && (
                          <div className="journal-tl-body">
                            {isEditing ? (
                              <div className="milestone-edit-box">
                                <input
                                  type="text"
                                  className="input"
                                  value={editTitle}
                                  onChange={(e) => setEditTitle(e.target.value)}
                                  onCompositionStart={editTitleIme.onCompositionStart}
                                  onCompositionEnd={editTitleIme.onCompositionEnd}
                                />
                                <textarea
                                  className="textarea milestone-summary-textarea"
                                  rows={4}
                                  value={editSummary}
                                  onChange={(e) => setEditSummary(e.target.value)}
                                />
                                <div className="milestone-form-actions">
                                  <button
                                    type="button"
                                    className="btn btn-sm"
                                    disabled={savingEdit}
                                    onClick={() => setEditingId(null)}
                                  >
                                    {t("common:actions.cancel")}
                                  </button>
                                  <button
                                    type="button"
                                    className="btn btn-primary btn-sm"
                                    disabled={savingEdit}
                                    onClick={() => void handleSaveEdit(ms.id)}
                                  >
                                    {t("common:actions.save")}
                                  </button>
                                </div>
                              </div>
                            ) : (
                              <>
                                {!isActive && (
                                  <div className="milestone-card-summary">
                                    {ms.summary || t("chat:memoryDrawer.milestones.noSummary")}
                                  </div>
                                )}
                                {ms.deliverables.length > 0 && (
                                  <div className="milestone-deliverables">
                                    {ms.deliverables.map((item, idx) => (
                                      <span
                                        key={`${ms.id}-deliv-${idx}`}
                                        className="milestone-deliv-tag"
                                      >
                                        {item}
                                      </span>
                                    ))}
                                  </div>
                                )}
                                <div className="milestone-card-footer">
                                  <div className="journal-footer-left">
                                    {isActive && ms.start_msg_id > 0 && (
                                      <button
                                        type="button"
                                        className="milestone-range-btn"
                                        title={t("chat:memoryDrawer.milestones.locateRangeTip")}
                                        onClick={() => onJumpToRange(ms.start_msg_id)}
                                      >
                                        {t("chat:memoryDrawer.milestones.startAnchorChip", {
                                          id: ms.start_msg_id,
                                        })}
                                      </button>
                                    )}
                                    {!isActive && rangeLabel && jumpId > 0 && (
                                      <button
                                        type="button"
                                        className="milestone-range-btn"
                                        title={t("chat:memoryDrawer.milestones.locateRangeTip")}
                                        onClick={() => onJumpToRange(jumpId)}
                                      >
                                        {t("chat:memoryDrawer.milestones.rangeChip", {
                                          range: rangeLabel,
                                        })}
                                      </button>
                                    )}
                                    {linkedCount > 0 && (
                                      <button
                                        type="button"
                                        className="memory-task-link-btn"
                                        onClick={() => onViewTaskJournals(ms.id)}
                                      >
                                        {t("chat:memoryDrawer.milestones.linkedStageReports", {
                                          count: linkedCount,
                                        })}
                                      </button>
                                    )}
                                  </div>
                                  {!isDissolved && !isActive && (
                                    <div className="milestone-card-actions">
                                      <button
                                        type="button"
                                        className="drawer-text-action"
                                        onClick={() => beginEdit(ms)}
                                      >
                                        {t("common:actions.edit")}
                                      </button>
                                      <button
                                        type="button"
                                        className="drawer-text-action is-danger"
                                        onClick={() => handleDelete(ms)}
                                      >
                                        {t("common:actions.delete")}
                                      </button>
                                    </div>
                                  )}
                                </div>
                              </>
                            )}
                          </div>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
              )}
            </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
