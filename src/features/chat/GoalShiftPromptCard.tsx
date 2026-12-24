import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { GoalShiftMeta } from "@/shared/types/domain";
import { TargetIcon } from "@/shared/ui/Icons";

interface GoalShiftPromptCardProps {
  roomId: string;
  msgId: number;
  goalShift: GoalShiftMeta;
  isRoomDissolved: boolean;
  isHighlighted: boolean;
}

export const GoalShiftPromptCard: React.FC<GoalShiftPromptCardProps> = ({
  roomId,
  msgId,
  goalShift,
  isRoomDissolved,
  isHighlighted,
}) => {
  const { t } = useTranslation(["chat"]);
  const toast = useAppStore((s) => s.toast);
  const [resolving, setResolving] = useState<"switch" | "keep" | null>(null);

  const status = goalShift.status || "pending";
  const oldGoal = (goalShift.old_goal || "").trim();
  const newGoal = (goalShift.new_goal || "").trim();
  const reason = (goalShift.reason || "").trim();
  const detectedBy = (goalShift.detected_by_name || "").trim();

  // When switching also emitted the full horizontal task-archive divider right below, collapse
  // this prompt cleanly so the timeline shows a single crisp boundary.
  if (status === "switched" && goalShift.milestone_created) {
    return null;
  }

  if (status === "switched") {
    return (
      <div
        data-msg-id={msgId}
        className={`msg-system ${isHighlighted ? "is-jump-highlight" : ""}`}
      >
        {newGoal
          ? t("chat:sysMsg.goal_shift_switched", { old_goal: oldGoal, new_goal: newGoal })
          : t("chat:sysMsg.goal_shift_cleared", { old_goal: oldGoal })}
      </div>
    );
  }

  if (status === "kept") {
    return (
      <div
        data-msg-id={msgId}
        className={`msg-system ${isHighlighted ? "is-jump-highlight" : ""}`}
      >
        {t("chat:sysMsg.goal_shift_kept", { old_goal: oldGoal })}
      </div>
    );
  }

  const handleResolve = async (action: "switch" | "keep") => {
    if (resolving || isRoomDissolved) return;
    setResolving(action);
    try {
      await ipc.resolveGoalShift(roomId, msgId, action);
    } catch (err) {
      toast((err as Error).message);
      setResolving(null);
    }
  };

  return (
    <div
      data-msg-id={msgId}
      className={`msg-goal-shift-card ${isHighlighted ? "is-jump-highlight" : ""}`}
    >
      <div className="msg-goal-shift-header">
        <span className="msg-goal-shift-header-left">
          <TargetIcon size={13} className="msg-goal-shift-icon" />
          <span className="msg-goal-shift-label">{t("chat:goalShift.badge")}</span>
        </span>
        {detectedBy && (
          <span className="msg-goal-shift-detector">
            {t("chat:goalShift.detectedBy", { name: detectedBy })}
          </span>
        )}
      </div>

      <div className="msg-goal-shift-body">
        {newGoal ? (
          <div className="msg-goal-shift-flow">
            {oldGoal && (
              <>
                <span className="msg-goal-shift-chip is-old" title={oldGoal}>
                  {oldGoal}
                </span>
                <span className="msg-goal-shift-arrow" aria-hidden="true">
                  →
                </span>
              </>
            )}
            <span className="msg-goal-shift-chip is-new" title={newGoal}>
              {newGoal}
            </span>
          </div>
        ) : (
          <div className="msg-goal-shift-flow">
            <span className="msg-goal-shift-end-text">
              {t("chat:goalShift.detectedEndPrefix")}
            </span>
            {oldGoal && (
              <span className="msg-goal-shift-chip is-old" title={oldGoal}>
                {oldGoal}
              </span>
            )}
          </div>
        )}

        {reason && <div className="msg-goal-shift-reason">{reason}</div>}
      </div>

      {!isRoomDissolved && (
        <div className="msg-goal-shift-footer">
          <button
            type="button"
            className="btn btn-sm"
            disabled={resolving !== null}
            onClick={() => void handleResolve("keep")}
          >
            {resolving === "keep"
              ? t("chat:goalShift.keeping")
              : t("chat:goalShift.keepBtn")}
          </button>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={resolving !== null}
            onClick={() => void handleResolve("switch")}
          >
            {resolving === "switch"
              ? t("chat:goalShift.switching")
              : newGoal
                ? t("chat:goalShift.switchBtn")
                : t("chat:goalShift.archiveClearBtn")}
          </button>
        </div>
      )}
    </div>
  );
};
