import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { AgentJournal, Room, RoomMilestone } from "@/shared/types/domain";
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
  const activeTask = useMemo(
    () => milestones.find((m) => m.status === "active") || null,
    [milestones]
  );
  const closedTasks = useMemo(
    () => milestones.filter((m) => m.status === "closed").reverse(),
    [milestones]
  );
  const activeTitle = (activeTask?.title || room.active_goal || "").trim();

  const stageReports = useMemo(
    () => journals.filter((j) => j.kind === "stage"),
    [journals]
  );
  const stageCountByTaskId = useMemo(() => {
    const map = new Map<string, number>();
    for (const task of milestones) {
      const count = stageReports.filter((j) => journalMatchesTask(j, task)).length;
      if (count > 0) map.set(task.id, count);
    }
    return map;
  }, [milestones, stageReports]);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [editSummary, setEditSummary] = useState("");
  const [savingEdit, setSavingEdit] = useState(false);

  const editTitleIme = useImeInput();

  const beginEdit = (ms: RoomMilestone) => {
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
        toast(t("chat:memoryDrawer.milestones.deletedToast"));
        await onRefresh();
      },
    });
  };

  const activeLinkedCount = activeTask ? stageCountByTaskId.get(activeTask.id) || 0 : 0;

  return (
    <div className="memory-tab-body">
      <div className="memory-phase-banner">
        <div className="memory-phase-banner-top">
          <div className="memory-phase-title-wrap">
            <span className={`memory-phase-pill ${activeTitle ? "" : "is-idle"}`}>
              {activeTitle
                ? t("chat:memoryDrawer.milestones.activeStatus")
                : t("chat:memoryDrawer.milestones.idleStatus")}
            </span>
            {activeTask && <span className="milestone-seq-badge">#{activeTask.seq}</span>}
            <span className="memory-phase-label">
              {activeTitle || t("chat:memoryDrawer.milestones.noActiveTask")}
            </span>
          </div>
        </div>
        <p className="memory-phase-hint">
          {activeTitle
            ? t("chat:memoryDrawer.milestones.activeTaskHint")
            : t("chat:memoryDrawer.milestones.idleTaskHint")}
        </p>
        {activeTask && (activeLinkedCount > 0 || activeTask.start_msg_id > 0) && (
          <div className="memory-phase-links">
            {activeTask.start_msg_id > 0 && (
              <button
                type="button"
                className="milestone-range-btn"
                title={t("chat:memoryDrawer.milestones.locateRangeTip")}
                onClick={() => onJumpToRange(activeTask.start_msg_id)}
              >
                {t("chat:memoryDrawer.milestones.startAnchorChip", {
                  id: activeTask.start_msg_id,
                })}
              </button>
            )}
            {activeLinkedCount > 0 && (
              <button
                type="button"
                className="memory-task-link-btn"
                onClick={() => onViewTaskJournals(activeTask.id)}
              >
                {t("chat:memoryDrawer.milestones.linkedStageReports", {
                  count: activeLinkedCount,
                })}
              </button>
            )}
          </div>
        )}
      </div>

      {loading && milestones.length === 0 ? (
        <div className="memory-empty-state">{t("common:status.loading")}</div>
      ) : closedTasks.length === 0 ? (
        <div className="memory-empty-state">
          <div className="memory-empty-title">
            {t("chat:memoryDrawer.milestones.emptyTitle")}
          </div>
          <div className="memory-empty-desc">
            {t("chat:memoryDrawer.milestones.emptyDesc")}
          </div>
        </div>
      ) : (
        <div className="milestone-list">
          {closedTasks.map((ms) => {
            const isEditing = editingId === ms.id;
            const rangeLabel =
              ms.start_msg_id > 0 && ms.end_msg_id >= ms.start_msg_id
                ? `#${ms.start_msg_id} ~ #${ms.end_msg_id}`
                : ms.end_msg_id > 0
                  ? `#${ms.end_msg_id}`
                  : "";
            const jumpId = ms.start_msg_id > 0 ? ms.start_msg_id : ms.end_msg_id;
            const linkedCount = stageCountByTaskId.get(ms.id) || 0;

            return (
              <div key={ms.id} className="milestone-card">
                <div className="milestone-card-head">
                  <div className="milestone-card-title-row">
                    <span className="milestone-seq-badge">#{ms.seq}</span>
                    {!isEditing && <span className="milestone-card-title">{ms.title}</span>}
                  </div>
                  <div className="milestone-card-meta">
                    <span>{formatTimestamp(ms.closed_at)}</span>
                  </div>
                </div>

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
                    <div className="milestone-card-summary">
                      {ms.summary || t("chat:memoryDrawer.milestones.noSummary")}
                    </div>
                    {ms.deliverables.length > 0 && (
                      <div className="milestone-deliverables">
                        {ms.deliverables.map((item, idx) => (
                          <span key={`${ms.id}-deliv-${idx}`} className="milestone-deliv-tag">
                            {item}
                          </span>
                        ))}
                      </div>
                    )}
                    <div className="milestone-card-footer">
                      <div className="journal-footer-left">
                        {rangeLabel && jumpId > 0 && (
                          <button
                            type="button"
                            className="milestone-range-btn"
                            title={t("chat:memoryDrawer.milestones.locateRangeTip")}
                            onClick={() => onJumpToRange(jumpId)}
                          >
                            {t("chat:memoryDrawer.milestones.rangeChip", { range: rangeLabel })}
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
                      {!isDissolved && (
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
            );
          })}
        </div>
      )}
    </div>
  );
};
