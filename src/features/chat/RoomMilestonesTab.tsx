import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { MilestonePrefill, Room, RoomMilestone } from "@/shared/types/domain";
import { formatTimestamp } from "@/shared/utils/formatters";

interface RoomMilestonesTabProps {
  room: Room;
  milestones: RoomMilestone[];
  loading: boolean;
  prefill: MilestonePrefill | null;
  onConsumePrefill: () => void;
  onRefresh: () => Promise<void>;
  onJumpToRange: (msgId: number) => void;
}

export const RoomMilestonesTab: React.FC<RoomMilestonesTabProps> = ({
  room,
  milestones,
  loading,
  prefill,
  onConsumePrefill,
  onRefresh,
  onJumpToRange,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const isDissolved = Boolean(room.dissolved_at);
  const latestClosed = milestones.length > 0 ? milestones[milestones.length - 1] : null;
  const currentPhaseSeq = latestClosed ? latestClosed.seq + 1 : 1;

  const activeGoal = (room.active_goal || "").trim();
  const [createOpen, setCreateOpen] = useState(Boolean(prefill));
  const [title, setTitle] = useState(prefill?.title || activeGoal);
  const [summary, setSummary] = useState("");
  const [endMsgId, setEndMsgId] = useState<number | undefined>(prefill?.endMsgId);
  const [resetSessions, setResetSessions] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [editSummary, setEditSummary] = useState("");
  const [savingEdit, setSavingEdit] = useState(false);

  useEffect(() => {
    if (!prefill) return;
    setCreateOpen(true);
    setTitle(prefill.title || "");
    setSummary("");
    setEndMsgId(prefill.endMsgId);
    setResetSessions(false);
    onConsumePrefill();
  }, [prefill, onConsumePrefill]);

  const handleCreate = async () => {
    if (submitting || isDissolved) return;
    const finalTitle =
      title.trim() ||
      t("chat:memoryDrawer.milestones.defaultTitle", { seq: currentPhaseSeq });
    setSubmitting(true);
    try {
      await ipc.createRoomMilestone(room.id, {
        title: finalTitle,
        summary: summary.trim() ? summary.trim() : undefined,
        end_msg_id: endMsgId,
        reset_member_sessions: resetSessions,
      });
      setTitle("");
      setSummary("");
      setEndMsgId(undefined);
      setResetSessions(false);
      setCreateOpen(false);
      toast(
        resetSessions
          ? t("chat:memoryDrawer.milestones.createdWithResetToast", {
              seq: currentPhaseSeq,
            })
          : t("chat:memoryDrawer.milestones.createdToast", {
              seq: currentPhaseSeq,
            })
      );
      await onRefresh();
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSubmitting(false);
    }
  };

  const titleIme = useImeInput(() => {
    void handleCreate();
  });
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

  const reversed = [...milestones].reverse();

  return (
    <div className="memory-tab-body">
      <div className="memory-phase-banner">
        <div className="memory-phase-banner-top">
          <div className="memory-phase-title-wrap">
            <span className="memory-phase-pill">M{currentPhaseSeq}</span>
            <span className="memory-phase-label">
              {activeGoal || t("chat:memoryDrawer.milestones.activePhaseLabel")}
            </span>
          </div>
          {!isDissolved && (
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => {
                setCreateOpen((v) => {
                  const next = !v;
                  if (next && !title.trim() && activeGoal) {
                    setTitle(activeGoal);
                  }
                  return next;
                });
              }}
            >
              {createOpen
                ? t("common:actions.cancel")
                : t("chat:memoryDrawer.milestones.markBtn")}
            </button>
          )}
        </div>
        <p className="memory-phase-hint">
          {latestClosed
            ? t("chat:memoryDrawer.milestones.activePhaseAfter", {
                seq: latestClosed.seq,
                endId: latestClosed.end_msg_id,
              })
            : t("chat:memoryDrawer.milestones.activePhaseInitial")}
        </p>
      </div>

      {createOpen && !isDissolved && (
        <div className="milestone-form-card">
          <div className="milestone-form-head">
            <span>
              {t("chat:memoryDrawer.milestones.formHeading", { seq: currentPhaseSeq })}
            </span>
            {typeof endMsgId === "number" && endMsgId > 0 && (
              <span className="milestone-anchor-tag">
                {t("chat:memoryDrawer.milestones.anchoredAt", { id: endMsgId })}
              </span>
            )}
          </div>
          <label className="milestone-field">
            <span className="milestone-field-label">
              {t("chat:memoryDrawer.milestones.titleLabel")}
            </span>
            <input
              type="text"
              className="input"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              onCompositionStart={titleIme.onCompositionStart}
              onCompositionEnd={titleIme.onCompositionEnd}
              onKeyDown={titleIme.onKeyDown}
              placeholder={t("chat:memoryDrawer.milestones.titlePlaceholder", {
                seq: currentPhaseSeq,
              })}
              autoFocus
            />
          </label>
          <label className="milestone-field">
            <span className="milestone-field-label">
              {t("chat:memoryDrawer.milestones.summaryLabel")}
            </span>
            <textarea
              className="textarea milestone-summary-textarea"
              rows={3}
              value={summary}
              onChange={(e) => setSummary(e.target.value)}
              placeholder={t("chat:memoryDrawer.milestones.summaryPlaceholder")}
            />
          </label>
          <label className="milestone-rollover-check">
            <input
              type="checkbox"
              checked={resetSessions}
              onChange={(e) => setResetSessions(e.target.checked)}
            />
            <span>{t("chat:memoryDrawer.milestones.resetSessionsLabel")}</span>
          </label>
          <div className="milestone-form-actions">
            <button
              type="button"
              className="btn btn-sm"
              disabled={submitting}
              onClick={() => {
                setCreateOpen(false);
                setEndMsgId(undefined);
              }}
            >
              {t("common:actions.cancel")}
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={submitting}
              onClick={() => void handleCreate()}
            >
              {submitting
                ? t("chat:memoryDrawer.milestones.creating")
                : t("chat:memoryDrawer.milestones.confirmMarkBtn")}
            </button>
          </div>
        </div>
      )}

      {loading && milestones.length === 0 ? (
        <div className="memory-empty-state">{t("common:status.loading")}</div>
      ) : reversed.length === 0 ? (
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
          {reversed.map((ms) => {
            const isEditing = editingId === ms.id;
            const rangeLabel =
              ms.start_msg_id > 0 && ms.end_msg_id >= ms.start_msg_id
                ? `#${ms.start_msg_id} ~ #${ms.end_msg_id}`
                : ms.end_msg_id > 0
                  ? `#${ms.end_msg_id}`
                  : "";
            const jumpId = ms.start_msg_id > 0 ? ms.start_msg_id : ms.end_msg_id;

            return (
              <div key={ms.id} className="milestone-card">
                <div className="milestone-card-head">
                  <div className="milestone-card-title-row">
                    <span className="milestone-seq-badge">M{ms.seq}</span>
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
                      {rangeLabel && jumpId > 0 ? (
                        <button
                          type="button"
                          className="milestone-range-btn"
                          title={t("chat:memoryDrawer.milestones.locateRangeTip")}
                          onClick={() => onJumpToRange(jumpId)}
                        >
                          {t("chat:memoryDrawer.milestones.rangeChip", { range: rangeLabel })}
                        </button>
                      ) : (
                        <span />
                      )}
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
