import type React from "react";
import { useTranslation } from "react-i18next";
import type { Agent, WorkOrderStatus, WorkStage, WorkUnit } from "@/shared/types/domain";
import { Select } from "@/shared/ui/Select";

export interface WorkUnitToolbarProps {
  orderStatus: WorkOrderStatus;
  activeStage: WorkStage | null;
  activeUnit: WorkUnit;
  activeAgent: Agent | null;
  isGitUnit: boolean;
  isKnowledgeUnit: boolean;
  isBlankSandboxUnit: boolean;
  isLazyInPlaceUnit?: boolean;
  isSourceRoomDissolved: boolean;
  selectedCheckpointId: string;
  onSelectCheckpoint: (id: string) => void;
  onRestoreCheckpoint: () => void;
  onOpenExternal: (target: string) => void;
}

export const WorkUnitToolbar: React.FC<WorkUnitToolbarProps> = ({
  orderStatus,
  activeStage,
  activeUnit,
  activeAgent,
  isGitUnit,
  isKnowledgeUnit,
  isBlankSandboxUnit,
  isLazyInPlaceUnit = false,
  isSourceRoomDissolved,
  selectedCheckpointId,
  onSelectCheckpoint,
  onRestoreCheckpoint,
  onOpenExternal,
}) => {
  const { t } = useTranslation(["work"]);

  return (
    <div className="wk-unit-toolbar">
      <div className="wk-unit-meta-pills">
        {activeAgent && (
          <span className="badge">
            {activeAgent.avatar_emoji} {activeAgent.name}
          </span>
        )}
        {activeStage?.stage_kind === "produce" ? (
          <>
            <span className="badge">
              {String(
                t(`work:drivers.${activeUnit.driver_id}` as never, {
                  defaultValue: activeUnit.driver_id,
                } as never)
              )}
            </span>
            {isBlankSandboxUnit && (
              <span className="badge ok" title={t("work:detail.blankSandboxNotice")}>
                {t("work:drivers.blank_sandbox")}
              </span>
            )}
            {isLazyInPlaceUnit && (
              <span className="badge warn" title={t("work:detail.lazyInPlaceNotice")}>
                {t("work:drivers.lazy_inplace")}
              </span>
            )}
            {typeof activeUnit.sandbox_meta?.branch === "string" &&
              activeUnit.sandbox_meta.branch && (
                <span className="badge ok">{activeUnit.sandbox_meta.branch}</span>
              )}
          </>
        ) : (
          <span className="badge warn">{t("work:create.stageReviewTag")}</span>
        )}
      </div>

      <div className="wk-unit-tools-right">
        {!isKnowledgeUnit && activeUnit.checkpoints.length > 0 && (
          <>
            <div style={{ minWidth: 172 }}>
              <Select
                value={selectedCheckpointId}
                onChange={onSelectCheckpoint}
                options={activeUnit.checkpoints.map((cp) => ({
                  value: cp.id,
                  label: t("work:detail.roundOption", {
                    round: cp.round,
                    count: cp.artifact_count,
                  }),
                }))}
              />
            </div>
            {!isSourceRoomDissolved && orderStatus !== "running" && orderStatus !== "delivered" && (
              <button type="button" className="btn btn-sm" onClick={onRestoreCheckpoint}>
                {t("work:detail.restoreBtn")}
              </button>
            )}
          </>
        )}

        {activeStage?.stage_kind === "produce" && !isKnowledgeUnit && (
          <div className="wk-ext-btns">
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => onOpenExternal("default")}
            >
              {t("work:detail.openFinder")}
            </button>
            {isGitUnit && (
              <>
                <button
                  type="button"
                  className="btn btn-sm"
                  title={t("work:detail.openCursor")}
                  onClick={() => onOpenExternal("cursor")}
                >
                  Cursor
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  title={t("work:detail.openVscode")}
                  onClick={() => onOpenExternal("vscode")}
                >
                  VS Code
                </button>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
