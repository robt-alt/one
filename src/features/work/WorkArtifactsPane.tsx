import type React from "react";
import { useTranslation } from "react-i18next";
import { resolveArtifactViewer } from "@/features/work/viewers/registry";
import { WorkArtifactTree } from "@/features/work/WorkArtifactTree";
import { WorkLiveActivityPanel } from "@/features/work/WorkLiveActivityPanel";
import type {
  Agent,
  ArtifactPreview,
  LiveWorkUnitState,
  WorkArtifact,
  WorkUnit,
} from "@/shared/types/domain";

export interface WorkArtifactsPaneProps {
  activeUnit: WorkUnit;
  activeAgent: Agent | null;
  unitActivityState: LiveWorkUnitState | undefined;
  hasPersistedSteps: boolean;
  isUnitRunning: boolean;
  effectiveUnitStatus: string;
  userBodyTab: "auto" | "activity" | "artifacts";
  onChangeBodyTab: (tab: "activity" | "artifacts") => void;
  displayedArtifacts: WorkArtifact[];
  selectedArtifactPath: string | null;
  onSelectArtifactPath: (path: string) => void;
  loadingPreview: boolean;
  preview: ArtifactPreview | null;
  selectedCheckpointId: string;
  artifactBaseCwd: string;
  canAnnotate: boolean;
  onAnnotate: (quote: string) => void;
  onOpenArtifactExternal: (relPath: string) => void;
  onSelectTimelineFile: (rawPath: string) => void;
}

/**
 * Dual-view body pane for file-producing WorkUnits switching between the live execution
 * activity timeline and the artifact file tree + viewer preview split.
 */
export const WorkArtifactsPane: React.FC<WorkArtifactsPaneProps> = ({
  activeUnit,
  activeAgent,
  unitActivityState,
  hasPersistedSteps,
  isUnitRunning,
  effectiveUnitStatus,
  userBodyTab,
  onChangeBodyTab,
  displayedArtifacts,
  selectedArtifactPath,
  onSelectArtifactPath,
  loadingPreview,
  preview,
  selectedCheckpointId,
  artifactBaseCwd,
  canAnnotate,
  onAnnotate,
  onOpenArtifactExternal,
  onSelectTimelineFile,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const hasActivityView = isUnitRunning || Boolean(unitActivityState) || hasPersistedSteps;
  const resolvedTab: "activity" | "artifacts" = !hasActivityView
    ? "artifacts"
    : userBodyTab === "auto"
      ? isUnitRunning && displayedArtifacts.length === 0
        ? "activity"
        : displayedArtifacts.length > 0
          ? "artifacts"
          : "activity"
      : userBodyTab;

  const ViewerPlugin = preview ? resolveArtifactViewer(preview.artifact_kind) : null;

  return (
    <>
      {hasActivityView && (
        <div className="wk-body-tabs">
          <button
            type="button"
            className={`wk-body-tab ${resolvedTab === "activity" ? "active" : ""}`}
            onClick={() => onChangeBodyTab("activity")}
          >
            {isUnitRunning && <span className="tc-live-dot" />}
            <span>{t("work:detail.tabActivity")}</span>
          </button>
          <button
            type="button"
            className={`wk-body-tab ${resolvedTab === "artifacts" ? "active" : ""}`}
            onClick={() => onChangeBodyTab("artifacts")}
          >
            <span>{t("work:detail.tabArtifacts", { count: displayedArtifacts.length })}</span>
          </button>
        </div>
      )}

      {resolvedTab === "activity" ? (
        <WorkLiveActivityPanel
          key={activeUnit.id}
          unit={activeUnit}
          agent={activeAgent}
          liveState={unitActivityState}
          isRunning={isUnitRunning}
          effectiveStatus={effectiveUnitStatus}
          onSelectArtifactFile={onSelectTimelineFile}
        />
      ) : (
        <div className="wk-artifacts-split">
          <WorkArtifactTree
            key={activeUnit.id}
            artifacts={displayedArtifacts}
            selectedPath={selectedArtifactPath}
            onSelect={onSelectArtifactPath}
          />

          <div className="wk-art-preview">
            {loadingPreview ? (
              <div className="wk-art-empty">{t("common:status.loading")}</div>
            ) : preview && ViewerPlugin ? (
              <ViewerPlugin.Component
                key={`${preview.relative_path}:${selectedCheckpointId}`}
                preview={preview}
                baseCwd={artifactBaseCwd}
                onAnnotate={canAnnotate ? onAnnotate : undefined}
                onOpenExternal={() => onOpenArtifactExternal(preview.relative_path)}
              />
            ) : (
              <div className="wk-art-empty">{t("work:detail.selectArtifactHint")}</div>
            )}
          </div>
        </div>
      )}
    </>
  );
};
