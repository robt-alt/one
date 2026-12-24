import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { GoalShiftMeta } from "@/shared/types/domain";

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

  // When switching also emitted the full horizontal Milestone divider right below, collapse
  // this prompt cleanly so the timeline shows a single crisp phase boundary.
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
      <div className="msg-goal-shift-head">
        <span className="msg-goal-shift-badge">{t("chat:goalShift.badge")}</span>
        <span className="msg-goal-shift-title">
          {newGoal ? (
            <>
              {t("chat:goalShift.detectedNewPrefix")}
              <strong className="msg-goal-shift-highlight">「{newGoal}」</strong>
              {oldGoal
                ? t("chat:goalShift.diffFromOldSuffix", { oldGoal })
                : ""}
            </>
          ) : (
            <>
              {t("chat:goalShift.detectedEndPrefix")}
              <strong className="msg-goal-shift-highlight">「{oldGoal}」</strong>
              {t("chat:goalShift.detectedEndSuffix")}
            </>
          )}
        </span>
      </div>

      {reason && <div className="msg-goal-shift-reason">{reason}</div>}

      {!isRoomDissolved && (
        <div className="msg-goal-shift-actions">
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
        </div>
      )}
    </div>
  );
};
