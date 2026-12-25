import type React from "react";
import { useTranslation } from "react-i18next";
import { WorkAssignReviewPanel } from "@/features/work/WorkAssignReviewPanel";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { Agent, Room, WorkOrder } from "@/shared/types/domain";
import { Select } from "@/shared/ui/Select";

interface WorkDeliveryFooterProps {
  order: WorkOrder;
  sourceRoom: Room | null;
  agents: Agent[];
  produceAgentIds: Set<string>;
  isSourceRoomDissolved: boolean;
  canPostToSourceRoom: boolean;
  canStart: boolean;
  canStop: boolean;
  canDeliverOrder: boolean;
  canAssignReview: boolean;
  isKnowledgeOnlyOrder: boolean;
  hasGitProduce: boolean;
  hasFileProduce: boolean;
  hasBlankSandboxProduce: boolean;
  isInPlaceFileOrder?: boolean;
  usesIsolatedOutputSubdir: boolean;
  outputPreviewBaseCwd: string;
  combinedConclusionText: string;
  busyAction: boolean;
  assignReviewOpen: boolean;
  onSetAssignReviewOpen: (open: boolean) => void;
  onToggleAssignReview: () => void;
  onConfirmAssignReviewers: (agentIds: string[]) => Promise<void>;
  reworkOpen: boolean;
  reworkFeedback: string;
  onChangeReworkFeedback: (val: string) => void;
  onSetReworkOpen: (open: boolean) => void;
  onToggleRework: () => void;
  onSendRework: () => Promise<void>;
  deliveryMode: string;
  onChangeDeliveryMode: (mode: string) => void;
  fileDeliveryMode: "one_outputs" | "apply_merge_back";
  onChangeFileDeliveryMode: (mode: "one_outputs" | "apply_merge_back") => void;
  commitMsg: string;
  onChangeCommitMsg: (msg: string) => void;
  targetSubdir: string;
  onChangeTargetSubdir: (subdir: string) => void;
  applyDeletes: boolean;
  onChangeApplyDeletes: (checked: boolean) => void;
  onApprove: () => Promise<void>;
  onStopOrder: () => Promise<void>;
  onDeliver: () => Promise<void>;
  onCancelOrder: () => void;
  onDeleteOrder: () => void;
  onSaveConclusionToSpace: () => void;
}

/**
 * Footer control bar for WorkDeliveryDock: review assignment, rework input, delivery strategy form
 * (Git / File Asset / Knowledge), and order lifecycle actions.
 */
export const WorkDeliveryFooter: React.FC<WorkDeliveryFooterProps> = ({
  order,
  sourceRoom,
  agents,
  produceAgentIds,
  isSourceRoomDissolved,
  canPostToSourceRoom,
  canStart,
  canStop,
  canDeliverOrder,
  canAssignReview,
  isKnowledgeOnlyOrder,
  hasGitProduce,
  hasFileProduce,
  hasBlankSandboxProduce,
  isInPlaceFileOrder = false,
  usesIsolatedOutputSubdir,
  outputPreviewBaseCwd,
  combinedConclusionText,
  busyAction,
  assignReviewOpen,
  onSetAssignReviewOpen,
  onToggleAssignReview,
  onConfirmAssignReviewers,
  reworkOpen,
  reworkFeedback,
  onChangeReworkFeedback,
  onSetReworkOpen,
  onToggleRework,
  onSendRework,
  deliveryMode,
  onChangeDeliveryMode,
  fileDeliveryMode,
  onChangeFileDeliveryMode,
  commitMsg,
  onChangeCommitMsg,
  targetSubdir,
  onChangeTargetSubdir,
  applyDeletes,
  onChangeApplyDeletes,
  onApprove,
  onStopOrder,
  onDeliver,
  onCancelOrder,
  onDeleteOrder,
  onSaveConclusionToSpace,
}) => {
  const { t } = useTranslation(["work", "common"]);

  const commitIme = useImeInput(() => {
    if (!busyAction) void onDeliver();
  });

  return (
    <div className="wk-dock-footer">
      {canAssignReview && assignReviewOpen && (
        <WorkAssignReviewPanel
          sourceRoom={sourceRoom}
          allAgents={agents}
          produceAgentIds={produceAgentIds}
          busy={busyAction}
          onCancel={() => onSetAssignReviewOpen(false)}
          onConfirm={onConfirmAssignReviewers}
        />
      )}

      {!isSourceRoomDissolved && reworkOpen && (
        <div className="wk-rework-box">
          <textarea
            rows={3}
            value={reworkFeedback}
            placeholder={t("work:detail.reworkPlaceholder")}
            onChange={(e) => onChangeReworkFeedback(e.target.value)}
          />
          <div className="wk-rework-acts">
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => onSetReworkOpen(false)}
            >
              {t("common:actions.cancel")}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busyAction || !reworkFeedback.trim()}
              onClick={() => void onSendRework()}
            >
              {t("work:detail.reworkSubmit")}
            </button>
          </div>
        </div>
      )}

      {canDeliverOrder && (
        <div className="wk-deliver-panel">
          {isKnowledgeOnlyOrder ? (
            <div className="wk-knowledge-deliver-hint">
              {canPostToSourceRoom
                ? t("work:detail.knowledgeDeliverHint")
                : t("work:detail.knowledgeDeliverHintStandalone")}
            </div>
          ) : (
            <>
              {hasGitProduce && (
                <div className="wk-deliver-row">
                  <div style={{ width: 200 }}>
                    <Select
                      value={deliveryMode}
                      onChange={onChangeDeliveryMode}
                      options={[
                        { value: "squash", label: t("work:deliveryModes.squash") },
                        { value: "merge", label: t("work:deliveryModes.merge") },
                        { value: "keep_branch", label: t("work:deliveryModes.keep_branch") },
                      ]}
                    />
                  </div>
                  <input
                    type="text"
                    className="wk-commit-input"
                    value={commitMsg}
                    placeholder={t("work:detail.commitMsgPlaceholder")}
                    onChange={(e) => onChangeCommitMsg(e.target.value)}
                    onCompositionStart={commitIme.onCompositionStart}
                    onCompositionEnd={commitIme.onCompositionEnd}
                    onKeyDown={commitIme.onKeyDown}
                  />
                </div>
              )}
              {hasFileProduce && !hasBlankSandboxProduce && !isInPlaceFileOrder && (
                <div className="wk-deliver-row">
                  <div style={{ width: 250 }}>
                    <Select
                      value={fileDeliveryMode}
                      onChange={(v) =>
                        onChangeFileDeliveryMode(
                          v === "apply_merge_back" ? "apply_merge_back" : "one_outputs"
                        )
                      }
                      options={[
                        {
                          value: "one_outputs",
                          label: t("work:deliveryModes.one_outputs"),
                        },
                        {
                          value: "apply_merge_back",
                          label: t("work:deliveryModes.apply_merge_back"),
                        },
                      ]}
                    />
                  </div>
                </div>
              )}
              {isInPlaceFileOrder && (
                <div className="wk-knowledge-deliver-hint">
                  {t("work:detail.inPlaceDeliverHint")}
                </div>
              )}
              {usesIsolatedOutputSubdir && (
                <div className="wk-subdir-box">
                  <div className="wk-deliver-row">
                    <label className="wk-subdir-label" htmlFor="wk-target-subdir-input">
                      {t("work:detail.targetSubdirLabel")}
                    </label>
                    <input
                      id="wk-target-subdir-input"
                      type="text"
                      className="wk-commit-input"
                      value={targetSubdir}
                      placeholder={t("work:detail.targetSubdirPlaceholder")}
                      onChange={(e) => onChangeTargetSubdir(e.target.value)}
                    />
                  </div>
                  {outputPreviewBaseCwd && targetSubdir.trim() && (
                    <div className="wk-subdir-hint">
                      {t("work:detail.targetSubdirHint", {
                        path: `${outputPreviewBaseCwd.replace(/[\\/]+$/, "")}/${targetSubdir.trim().replace(/^[\\/]+/, "")}`,
                      })}
                    </div>
                  )}
                </div>
              )}
              {hasFileProduce && !usesIsolatedOutputSubdir && !isInPlaceFileOrder && (
                <label className="inline-check" style={{ fontSize: 12 }}>
                  <input
                    type="checkbox"
                    checked={applyDeletes}
                    onChange={(e) => onChangeApplyDeletes(e.target.checked)}
                  />
                  <span>{t("work:detail.applyDeletesCheck")}</span>
                </label>
              )}
            </>
          )}
        </div>
      )}

      <div className="wk-footer-btn-row">
        <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
          {isSourceRoomDissolved ? (
            <span style={{ fontSize: 12, color: "var(--text-muted)" }}>
              {t("work:detail.dissolvedReadOnlyHint")}
            </span>
          ) : (
            <>
              {order.status !== "delivered" && order.status !== "cancelled" ? (
                <button
                  type="button"
                  className="btn btn-sm btn-danger-ghost"
                  disabled={busyAction}
                  onClick={onCancelOrder}
                >
                  {t("work:detail.cancelOrderBtn")}
                </button>
              ) : (
                <button
                  type="button"
                  className="btn btn-sm btn-danger-ghost"
                  disabled={busyAction}
                  onClick={onDeleteOrder}
                >
                  {t("work:detail.deleteOrderBtn")}
                </button>
              )}
              {(order.status === "ready_to_deliver" ||
                order.status === "paused" ||
                order.status === "awaiting_stage_gate" ||
                order.status === "awaiting_review" ||
                order.status === "awaiting_rework" ||
                order.status === "failed") && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={busyAction}
                  onClick={onToggleRework}
                >
                  {t("work:detail.reworkBtn")}
                </button>
              )}
              {canAssignReview && (
                <button
                  type="button"
                  className={`btn btn-sm ${assignReviewOpen ? "is-active-toggle" : ""}`}
                  disabled={busyAction}
                  onClick={onToggleAssignReview}
                >
                  {t("work:detail.assignReviewBtn")}
                </button>
              )}
            </>
          )}
        </div>

        <div style={{ display: "flex", gap: 6 }}>
          {combinedConclusionText &&
            (isSourceRoomDissolved ||
              order.status === "ready_to_deliver" ||
              order.status === "delivered") &&
            order.root_workspace_id && (
              <button
                type="button"
                className="btn btn-sm"
                disabled={busyAction}
                onClick={onSaveConclusionToSpace}
              >
                📄 {t("work:detail.saveConclusionToSpace")}
              </button>
            )}
          {canStop && (
            <button
              type="button"
              className="btn btn-sm wk-stop-btn"
              disabled={busyAction}
              onClick={() => void onStopOrder()}
            >
              <span className="wk-stop-square" aria-hidden="true" />
              <span>{busyAction ? t("work:detail.stoppingBtn") : t("work:detail.stopOrderBtn")}</span>
            </button>
          )}
          {canStart && (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busyAction}
              onClick={() => void onApprove()}
            >
              {order.status === "pending_approval"
                ? t("work:card.approveBtn")
                : order.status === "paused"
                  ? t("work:card.resumeBtn")
                  : order.status === "failed"
                    ? t("work:card.retryBtn")
                    : t("work:card.continueBtn")}
            </button>
          )}
          {canDeliverOrder && (
            <button
              type="button"
              className={`btn btn-sm ${canStart ? "" : "btn-primary"}`}
              disabled={
                busyAction ||
                (usesIsolatedOutputSubdir && !isKnowledgeOnlyOrder && !targetSubdir.trim())
              }
              onClick={() => void onDeliver()}
            >
              {busyAction
                ? t("work:detail.deliveringBtn")
                : isKnowledgeOnlyOrder
                  ? canPostToSourceRoom
                    ? t("work:detail.publishConclusionBtn")
                    : t("work:detail.completeConclusionBtn")
                  : t("work:detail.deliverNowBtn")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
