import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import {
  createDraftStage,
  createDraftUnit,
  defaultExecutionModeForRole,
  defaultStageKindForRole,
  defaultStageTitleForRole,
  pickDefaultAgentForRole,
  suggestNextStageRole,
  type DraftStage,
  type DraftUnit,
  type RosterAgentLike,
  type StageExecutionMode,
} from "@/features/work/pipelinePlanner";
import type {
  Agent,
  DriverDetectionInfo,
  WorkStageKind,
} from "@/shared/types/domain";
import { FolderIcon } from "@/shared/ui/Icons";
import { Select, type SelectOption } from "@/shared/ui/Select";
import {
  getAgentRoleLabel,
  getAgentRoleOptions,
  normalizeAgentRoleKey,
  type AgentRoleKey,
} from "@/shared/utils/agentRoles";
import { folderBaseName } from "@/shared/utils/media";

interface StagePipelineEditorProps {
  stages: DraftStage[];
  onChange: React.Dispatch<React.SetStateAction<DraftStage[]>>;
  roomMembers: RosterAgentLike[];
  allAgents: Agent[];
  wsOptions: SelectOption[];
  defaultWorkspaceId: string;
  defaultWorkspaceName: string;
  defaultCwd: string;
  resolveWsCwd: (wsId: string) => string;
  driverInfoByCwd: Record<string, DriverDetectionInfo>;
  onPickFolder: (initialDir: string) => Promise<string | null>;
  skippedPlanningMembers: RosterAgentLike[];
  onIncludePlanningStage: () => void;
  canResetFromRoster: boolean;
  onResetFromRoster: () => void;
}

/**
 * Interactive visual editor for dynamic multi-role serial stages & per-stage parallel units.
 * Single Responsibility: stage/unit CRUD, ordering, role/kind switching, and pipeline preview.
 */
export const StagePipelineEditor: React.FC<StagePipelineEditorProps> = ({
  stages,
  onChange,
  roomMembers,
  allAgents,
  wsOptions,
  defaultWorkspaceId,
  defaultWorkspaceName,
  defaultCwd,
  resolveWsCwd,
  driverInfoByCwd,
  onPickFolder,
  skippedPlanningMembers,
  onIncludePlanningStage,
  canResetFromRoster,
  onResetFromRoster,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const [expandedBriefUnits, setExpandedBriefUnits] = useState<Record<string, boolean>>({});

  const roleOptions = useMemo(() => {
    return getAgentRoleOptions(t).filter(
      (opt) => opt.value !== "coordination" && opt.value !== "companion"
    );
  }, [t]);

  const roomMemberIds = useMemo(
    () => new Set(roomMembers.map((m) => m.id)),
    [roomMembers]
  );

  const buildAgentOptionsForRole = (roleKey: AgentRoleKey): SelectOption[] => {
    const scored = allAgents.map((a) => {
      const inRoom = roomMemberIds.has(a.id);
      const rk = normalizeAgentRoleKey(a.title);
      const roleMatch = rk === roleKey;
      const score = (inRoom ? 2 : 0) + (roleMatch ? 1 : 0);
      const roomTag = inRoom ? ` · ${t("work:create.inRoomTag")}` : "";
      return {
        score,
        option: {
          value: a.id,
          label: `${a.avatar_emoji} ${a.name}`,
          description: `${getAgentRoleLabel(rk, t)}${roomTag}`,
        },
      };
    });
    scored.sort((a, b) => b.score - a.score);
    return scored.map((s) => s.option);
  };

  const updateStage = (stageKey: string, updater: (st: DraftStage) => DraftStage) => {
    onChange((prev) => prev.map((st) => (st.key === stageKey ? updater(st) : st)));
  };

  const moveStage = (idx: number, delta: -1 | 1) => {
    onChange((prev) => {
      const nextIdx = idx + delta;
      if (nextIdx < 0 || nextIdx >= prev.length) return prev;
      const copy = [...prev];
      const [item] = copy.splice(idx, 1);
      copy.splice(nextIdx, 0, item);
      return copy;
    });
  };

  const removeStage = (stageKey: string) => {
    onChange((prev) => prev.filter((st) => st.key !== stageKey));
  };

  const backfillProduceUnits = (units: DraftUnit[]): DraftUnit[] =>
    units.map((u) => ({
      ...u,
      workspaceId: u.workspaceId || defaultWorkspaceId,
      targetCwd: u.targetCwd.trim() ? u.targetCwd : defaultCwd,
    }));

  const handleRoleChange = (stageKey: string, nextRole: AgentRoleKey) => {
    updateStage(stageKey, (st) => {
      const nextKind = defaultStageKindForRole(nextRole);
      const nextExecMode = defaultExecutionModeForRole(nextRole);
      const nextTitle = st.titleCustomized
        ? st.title
        : defaultStageTitleForRole(nextRole, t);
      const currentAgent = allAgents.find((a) => a.id === st.units[0]?.agentId);
      const shouldReassignFirst =
        st.units.length === 1 &&
        (!currentAgent || normalizeAgentRoleKey(currentAgent.title) !== nextRole);
      let nextUnits = shouldReassignFirst
        ? st.units.map((u) => ({
            ...u,
            agentId: pickDefaultAgentForRole(nextRole, roomMembers, allAgents) || u.agentId,
          }))
        : st.units;
      if (nextKind === "produce" && nextExecMode === "edit_files") {
        nextUnits = backfillProduceUnits(nextUnits);
      }
      return {
        ...st,
        roleKey: nextRole,
        stageKind: nextKind,
        executionMode: nextExecMode,
        title: nextTitle,
        units: nextUnits,
      };
    });
  };

  const handleKindChange = (stageKey: string, nextKind: WorkStageKind) => {
    updateStage(stageKey, (st) => {
      const nextExecMode: StageExecutionMode =
        nextKind === "review" ? "read_only" : st.executionMode;
      return {
        ...st,
        stageKind: nextKind,
        executionMode: nextExecMode,
        units:
          nextKind === "produce" && nextExecMode === "edit_files"
            ? backfillProduceUnits(st.units)
            : st.units,
      };
    });
  };

  const handleExecutionModeChange = (stageKey: string, nextMode: StageExecutionMode) => {
    updateStage(stageKey, (st) => ({
      ...st,
      executionMode: nextMode,
      units: nextMode === "edit_files" ? backfillProduceUnits(st.units) : st.units,
    }));
  };

  const updateUnit = (stageKey: string, unitKey: string, patch: Partial<DraftUnit>) => {
    updateStage(stageKey, (st) => ({
      ...st,
      units: st.units.map((u) => (u.key === unitKey ? { ...u, ...patch } : u)),
    }));
  };

  const addUnitToStage = (stage: DraftStage) => {
    const usedIds = stage.units.map((u) => u.agentId);
    const nextAgentId = pickDefaultAgentForRole(stage.roleKey, roomMembers, allAgents, usedIds);
    const pickedAgent = allAgents.find((a) => a.id === nextAgentId);
    const nextTitle =
      stage.stageKind === "review"
        ? pickedAgent?.name || t("work:create.defaultReviewUnit")
        : pickedAgent && !usedIds.includes(pickedAgent.id)
          ? pickedAgent.name
          : t("work:create.defaultParallelUnitTitle", { index: stage.units.length + 1 });

    updateStage(stage.key, (st) => ({
      ...st,
      units: [
        ...st.units,
        createDraftUnit({
          title: nextTitle,
          workspaceId: st.units[0]?.workspaceId || defaultWorkspaceId,
          targetCwd: st.units[0]?.targetCwd || defaultCwd,
          agentId: nextAgentId,
        }),
      ],
    }));
  };

  const removeUnitFromStage = (stageKey: string, unitKey: string) => {
    updateStage(stageKey, (st) => ({
      ...st,
      units: st.units.filter((u) => u.key !== unitKey),
    }));
  };

  const handleAddStage = () => {
    const nextRole = suggestNextStageRole(stages, roomMembers);
    const nextKind = defaultStageKindForRole(nextRole);
    const nextAgentId = pickDefaultAgentForRole(nextRole, roomMembers, allAgents);
    const newStage = createDraftStage({
      roleKey: nextRole,
      stageKind: nextKind,
      units: [
        createDraftUnit({
          title:
            nextKind === "review"
              ? t("work:create.defaultReviewUnit")
              : defaultWorkspaceName || t("work:create.defaultUnitTitle"),
          workspaceId: defaultWorkspaceId,
          targetCwd: defaultCwd,
          agentId: nextAgentId,
        }),
      ],
      t,
    });
    onChange((prev) => [...prev, newStage]);
  };

  const hasPlanningStage = stages.some((s) => s.roleKey === "planning");

  return (
    <div className="wk-stages-box">
      <div className="wk-stages-header">
        <div className="wk-stages-header-left">
          <span className="field-label-text">{t("work:create.stagesSection")}</span>
          <span className="wk-stage-count-badge">
            {t("work:create.stagesCount", { count: stages.length })}
          </span>
        </div>
        <div className="wk-stages-header-acts">
          {skippedPlanningMembers.length > 0 && !hasPlanningStage && (
            <button
              type="button"
              className="wk-inline-pill-btn"
              title={t("work:create.includePlanningTip")}
              onClick={onIncludePlanningStage}
            >
              {t("work:create.includePlanningBtn")}
            </button>
          )}
          {canResetFromRoster && (
            <button
              type="button"
              className="btn-link"
              onClick={onResetFromRoster}
            >
              {t("work:create.resetFromRoster")}
            </button>
          )}
        </div>
      </div>

      {stages.length > 0 && (
        <div className="wk-pipeline-strip" aria-label={t("work:create.pipelinePreviewLabel")}>
          {stages.map((st, idx) => (
            <span key={st.key} className="wk-pipeline-strip-item">
              {idx > 0 && <span className="wk-pipeline-arrow">→</span>}
              <span className={`wk-pipeline-chip is-${st.stageKind}`}>
                <span className="wk-pipeline-idx">{idx + 1}</span>
                <span>{st.title || getAgentRoleLabel(st.roleKey, t)}</span>
                <span className="wk-pipeline-cnt">
                  {st.units.length > 1
                    ? t("work:create.parallelCountShort", { count: st.units.length })
                    : t("work:create.singleCountShort")}
                </span>
              </span>
            </span>
          ))}
        </div>
      )}

      {stages.map((stage, stageIdx) => {
        const isReview = stage.stageKind === "review";
        const agentOptions = buildAgentOptionsForRole(stage.roleKey);
        const hasPriorProduce = stages
          .slice(0, stageIdx)
          .some((s) => s.stageKind === "produce");
        const reviewOrderWarn = isReview && !hasPriorProduce;

        return (
          <div
            key={stage.key}
            className={`wk-stage-draft ${isReview ? "is-review" : ""} ${
              reviewOrderWarn ? "is-warn" : ""
            }`}
          >
            <div className="wk-stage-draft-head">
              <div className="wk-stage-head-main">
                <span className={`wk-stage-step-num ${isReview ? "is-review" : ""}`}>
                  {stageIdx + 1}
                </span>
                <input
                  type="text"
                  className="wk-stage-title-input"
                  value={stage.title}
                  placeholder={getAgentRoleLabel(stage.roleKey, t)}
                  onChange={(e) =>
                    updateStage(stage.key, (st) => ({
                      ...st,
                      title: e.target.value,
                      titleCustomized: e.target.value.trim().length > 0,
                    }))
                  }
                />
                <div className="wk-stage-role-select">
                  <Select
                    value={stage.roleKey}
                    options={roleOptions}
                    onChange={(val) => handleRoleChange(stage.key, val as AgentRoleKey)}
                  />
                </div>
                <div className="wk-kind-toggle" role="group">
                  <button
                    type="button"
                    className={`wk-kind-btn ${!isReview ? "active" : ""}`}
                    onClick={() => handleKindChange(stage.key, "produce")}
                  >
                    {t("work:create.stageProduceTag")}
                  </button>
                  <button
                    type="button"
                    className={`wk-kind-btn ${isReview ? "active" : ""}`}
                    onClick={() => handleKindChange(stage.key, "review")}
                  >
                    {t("work:create.stageReviewTag")}
                  </button>
                </div>
              </div>

              <div className="wk-stage-head-ops">
                <button
                  type="button"
                  className="wk-stage-op-btn"
                  disabled={stageIdx === 0}
                  title={t("work:create.moveStageUp")}
                  aria-label={t("work:create.moveStageUp")}
                  onClick={() => moveStage(stageIdx, -1)}
                >
                  ↑
                </button>
                <button
                  type="button"
                  className="wk-stage-op-btn"
                  disabled={stageIdx === stages.length - 1}
                  title={t("work:create.moveStageDown")}
                  aria-label={t("work:create.moveStageDown")}
                  onClick={() => moveStage(stageIdx, 1)}
                >
                  ↓
                </button>
                {stages.length > 1 && (
                  <button
                    type="button"
                    className="wk-stage-op-btn is-danger"
                    title={t("work:create.removeStage")}
                    aria-label={t("work:create.removeStage")}
                    onClick={() => removeStage(stage.key)}
                  >
                    ×
                  </button>
                )}
              </div>
            </div>

            {reviewOrderWarn && (
              <div className="wk-stage-order-warn">
                {t("work:create.reviewRequiresProduce")}
              </div>
            )}

            <div className="wk-stage-units-list">
              {stage.units.map((u, uIdx) => {
                const drv = u.targetCwd.trim()
                  ? driverInfoByCwd[u.targetCwd.trim()]
                  : undefined;
                const briefOpen = Boolean(expandedBriefUnits[u.key]);
                const hasBrief = Boolean(u.briefOverride.trim());
                return (
                  <div key={u.key} className="wk-unit-draft">
                    <div className="wk-unit-draft-top">
                      <input
                        type="text"
                        className="wk-unit-title-input"
                        value={u.title}
                        placeholder={
                          isReview
                            ? t("work:create.defaultReviewUnit")
                            : t("work:create.unitTitlePlaceholder")
                        }
                        onChange={(e) => updateUnit(stage.key, u.key, { title: e.target.value })}
                      />
                      <div className="wk-unit-agent-pick">
                        <Select
                          value={u.agentId}
                          options={agentOptions}
                          placeholder={t("work:create.unitAgentLabel")}
                          onChange={(val) => updateUnit(stage.key, u.key, { agentId: val })}
                        />
                      </div>
                      {!isReview && (
                        <button
                          type="button"
                          className={`wk-unit-note-toggle ${briefOpen || hasBrief ? "active" : ""}`}
                          title={t("work:create.unitBriefTip")}
                          onClick={() =>
                            setExpandedBriefUnits((prev) => ({
                              ...prev,
                              [u.key]: !prev[u.key],
                            }))
                          }
                        >
                          {t("work:create.unitBriefToggle")}
                        </button>
                      )}
                      {stage.units.length > 1 && (
                        <button
                          type="button"
                          className="btn-link danger"
                          onClick={() => removeUnitFromStage(stage.key, u.key)}
                        >
                          {t("work:create.removeUnit")}
                        </button>
                      )}
                    </div>

                    {!isReview && stage.executionMode === "edit_files" && (
                      <div className="wk-unit-draft-grid">
                        <div className="wk-unit-field">
                          <Select
                            value={u.workspaceId}
                            options={wsOptions}
                            onChange={(val) => {
                              const nextCwd = resolveWsCwd(val);
                              updateUnit(stage.key, u.key, {
                                workspaceId: val,
                                targetCwd: nextCwd,
                              });
                            }}
                          />
                        </div>
                        <div className="wk-unit-field">
                          <div className="wk-dir-picker-row">
                            <button
                              type="button"
                              className="wk-dir-chip-btn"
                              title={u.targetCwd || t("work:create.unitDirPlaceholder")}
                              onClick={async () => {
                                const picked = await onPickFolder(u.targetCwd);
                                if (picked) {
                                  updateUnit(stage.key, u.key, { targetCwd: picked });
                                }
                              }}
                            >
                              <FolderIcon size={13} />
                              <span>
                                {u.targetCwd
                                  ? folderBaseName(u.targetCwd)
                                  : t("work:create.unitDirPlaceholder")}
                              </span>
                            </button>
                            {drv && (
                              <span
                                className={`wk-drv-badge ${
                                  drv.is_git_repo ? "is-git" : "is-asset"
                                }`}
                                title={
                                  drv.current_branch
                                    ? `${drv.driver_id} · ${drv.current_branch}`
                                    : drv.driver_id
                                }
                              >
                                {String(
                                  t(`work:drivers.${drv.driver_id}` as never, {
                                    defaultValue: drv.driver_id,
                                  } as never)
                                )}
                                {drv.current_branch ? ` · ${drv.current_branch}` : ""}
                              </span>
                            )}
                          </div>
                        </div>
                      </div>
                    )}

                    {!isReview && briefOpen && (
                      <div className="wk-unit-brief-box">
                        <input
                          type="text"
                          value={u.briefOverride}
                          placeholder={t("work:create.unitBriefPlaceholder", {
                            index: uIdx + 1,
                          })}
                          onChange={(e) =>
                            updateUnit(stage.key, u.key, { briefOverride: e.target.value })
                          }
                        />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>

            <div className="wk-stage-draft-foot">
              <button
                type="button"
                className="btn-link"
                onClick={() => addUnitToStage(stage)}
              >
                {isReview
                  ? t("work:create.addParallelReviewer")
                  : t("work:create.addParallelUnit")}
              </button>
              {isReview ? (
                <span className="wk-stage-foot-hint">{t("work:create.reviewAutoCwdHint")}</span>
              ) : (
                <div className="wk-exec-mode-bar">
                  <div className="wk-kind-toggle" role="group">
                    <button
                      type="button"
                      className={`wk-kind-btn ${stage.executionMode === "read_only" ? "active" : ""}`}
                      onClick={() => handleExecutionModeChange(stage.key, "read_only")}
                    >
                      {t("work:create.execModeReadOnly")}
                    </button>
                    <button
                      type="button"
                      className={`wk-kind-btn ${stage.executionMode === "edit_files" ? "active" : ""}`}
                      onClick={() => handleExecutionModeChange(stage.key, "edit_files")}
                    >
                      {t("work:create.execModeEditFiles")}
                    </button>
                  </div>
                  {stage.executionMode === "read_only" && (
                    <span className="wk-stage-foot-hint">{t("work:create.execModeReadOnlyHint")}</span>
                  )}
                </div>
              )}
            </div>
          </div>
        );
      })}

      <button
        type="button"
        className="wk-add-stage-btn"
        onClick={handleAddStage}
      >
        {t("work:create.addStageBtn")}
      </button>
    </div>
  );
};
