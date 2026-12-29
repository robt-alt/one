import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import {
  createDraftStage,
  createDraftUnit,
  type DraftStage,
  type RosterAgentLike,
} from "@/features/work/pipelinePlanner";
import { StagePipelineEditor } from "@/features/work/StagePipelineEditor";
import type {
  TaskContractItem,
  TaskUrgencyLevel,
} from "@/features/work/taskProjection";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  Agent,
  ApprovalPolicy,
  BorrowedAgentLease,
  DriverDetectionInfo,
  HumanMember,
  IsolationMode,
  ProjectDoc,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { ChevronDownIcon, ChevronRightIcon, PlusIcon } from "@/shared/ui/Icons";
import type { SelectOption } from "@/shared/ui/Select";

interface TaskCreateStepConfirmProps {
  rawInput: string;
  title: string;
  contractItems: TaskContractItem[];
  stages: DraftStage[];
  isolation: IsolationMode;
  policy: ApprovalPolicy;
  urgencyLevel: TaskUrgencyLevel;
  designatedMemberIds: string[];
  humanMembers: HumanMember[];
  borrowedLeases: BorrowedAgentLease[];
  selectedDocIds: number[];
  projectDocs: ProjectDoc[];
  roomMembers: RosterAgentLike[];
  allAgents: Agent[];
  wsOptions: SelectOption[];
  defaultWorkspaceId: string;
  defaultWorkspaceName: string;
  defaultCwd: string;
  resolveWsCwd: (wsId: string) => string;
  driverInfoByCwd: Record<string, DriverDetectionInfo>;
  onPickFolder: (currentDir: string) => Promise<string | null>;
  skippedPlanningMembers: RosterAgentLike[];
  canResetFromRoster: boolean;
  onEditVerbatim: () => void;
  onChangeTitle: (val: string) => void;
  onChangeContractItems: (items: TaskContractItem[]) => void;
  onReExtractContract: () => void;
  onChangeStages: React.Dispatch<React.SetStateAction<DraftStage[]>>;
  onIncludePlanningStage: () => void;
  onResetFromRoster: () => void;
  onSubmit: () => void;
}

/**
 * 01-G · 新建任务 ② 确认拆解 (1:1 Penpot prototype alignment):
 * - Zone A: Anchored verbatim `原话` strip with `修改原话 ›`
 * - Zone B: `结构化任务契约` (inline title chip + `目标` / `验收` / amber `待补` rows)
 * - Zone C: Horizontal `执行分工` clickable chip chain (`环节 · 成员 ⌄ → ...`) + deterministic lock note + summary metadata
 */
export const TaskCreateStepConfirm: React.FC<TaskCreateStepConfirmProps> = ({
  rawInput,
  title,
  contractItems,
  stages,
  isolation,
  policy,
  urgencyLevel,
  designatedMemberIds,
  humanMembers,
  borrowedLeases,
  selectedDocIds,
  projectDocs,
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
  canResetFromRoster,
  onEditVerbatim,
  onChangeTitle,
  onChangeContractItems,
  onReExtractContract,
  onChangeStages,
  onIncludePlanningStage,
  onResetFromRoster,
  onSubmit,
}) => {
  const { t } = useTranslation(["work", "chat", "common"]);
  const [openStageKey, setOpenStageKey] = useState<string | null>(null);
  const [editingGapId, setEditingGapId] = useState<string | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const flowRef = useRef<HTMLDivElement>(null);
  const closeStagePopover = useCallback(() => setOpenStageKey(null), []);
  useDismissibleLayer(flowRef, openStageKey !== null, closeStagePopover);

  const titleIme = useImeInput(() => {
    onSubmit();
  });

  const agentById = useMemo(() => new Map(allAgents.map((a) => [a.id, a])), [allAgents]);
  const lockedBorrowAgentIds = useMemo(
    () =>
      new Set(
        borrowedLeases
          .filter((l) => l.priorityLock && l.workspaceId === defaultWorkspaceId)
          .map((l) => l.agentId)
      ),
    [borrowedLeases, defaultWorkspaceId]
  );

  const designatedNames = useMemo(
    () =>
      designatedMemberIds
        .map((id) => humanMembers.find((m) => m.id === id)?.name)
        .filter((n): n is string => Boolean(n)),
    [designatedMemberIds, humanMembers]
  );

  const selectedDocTitles = useMemo(
    () =>
      projectDocs
        .filter((d) => selectedDocIds.includes(d.id))
        .map((d) => d.title),
    [projectDocs, selectedDocIds]
  );

  const lockedOwnerSummary = useMemo(() => {
    const names = Array.from(
      new Set(
        stages
          .flatMap((st) => st.units.map((u) => agentById.get(u.agentId)?.name))
          .filter((n): n is string => Boolean(n))
      )
    );
    return names.join("、");
  }, [stages, agentById]);

  const updateContractItem = (id: string, patch: Partial<TaskContractItem>) => {
    onChangeContractItems(
      contractItems.map((item) => (item.id === id ? { ...item, ...patch } : item))
    );
  };

  const removeContractItem = (id: string) => {
    onChangeContractItems(contractItems.filter((item) => item.id !== id));
  };

  const addContractItem = () => {
    const next: TaskContractItem = {
      id: `c_custom_${Date.now()}`,
      kind: contractItems.some((i) => i.kind === "goal") ? "accept" : "goal",
      text: "",
    };
    onChangeContractItems([...contractItems, next]);
  };

  const updateStageTitle = (stageKey: string, nextTitle: string) => {
    onChangeStages((prev) =>
      prev.map((st) =>
        st.key === stageKey
          ? {
              ...st,
              title: nextTitle,
              titleCustomized: true,
              units:
                st.units.length === 1
                  ? [{ ...st.units[0], title: nextTitle }]
                  : st.units,
            }
          : st
      )
    );
  };

  const swapStagePrimaryAgent = (stageKey: string, agentId: string) => {
    onChangeStages((prev) =>
      prev.map((st) =>
        st.key === stageKey
          ? {
              ...st,
              units: st.units.map((u, idx) => (idx === 0 ? { ...u, agentId } : u)),
            }
          : st
      )
    );
    setOpenStageKey(null);
  };

  const removeStage = (stageKey: string) => {
    if (stages.length <= 1) return;
    onChangeStages((prev) => prev.filter((st) => st.key !== stageKey));
    setOpenStageKey(null);
  };

  const addStageStep = () => {
    const defaultAgent = allAgents[0]?.id || "";
    const nextStage = createDraftStage({
      roleKey: "execution",
      stageKind: "produce",
      units: [
        createDraftUnit({
          title: t("work:createV2.newStepDefaultTitle", { index: stages.length + 1 }),
          workspaceId: defaultWorkspaceId,
          targetCwd: defaultCwd,
          agentId: defaultAgent,
        }),
      ],
      t,
    });
    onChangeStages((prev) => [...prev, nextStage]);
  };

  const metaParts: string[] = [];
  if (designatedNames.length > 0) {
    metaParts.push(`${t("work:createV2.designatedMetaPrefix")}${designatedNames.join("、")}`);
  }
  metaParts.push(defaultWorkspaceName);
  metaParts.push(t(`work:createV2.urgency.${urgencyLevel}`));
  metaParts.push(t(`work:createV2.policyShort.${policy}`));
  if (selectedDocTitles.length > 0) {
    metaParts.push(selectedDocTitles.join("、"));
  }

  return (
    <div className="tkc-step2 one-view-enter">
      {/* Zone A · Anchored Verbatim Strip */}
      <div className="tkc-orig-strip">
        <div className="tkc-obsidian-rule" aria-hidden="true" />
        <div className="tkc-orig-content">
          <div className="tkc-orig-head">
            <span className="tkc-orig-tag">{t("work:createV2.rawInputTag")}</span>
            <button
              type="button"
              className="tkc-orig-edit-link"
              onClick={onEditVerbatim}
            >
              {t("work:createV2.editVerbatimLink")}
            </button>
          </div>
          <p className="tkc-orig-text">{rawInput.trim() || title}</p>
        </div>
      </div>

      {/* Zone B · Structured Task Contract */}
      <div className="tkc-contract-zone">
        <div className="tkc-contract-head">
          <div className="tkc-contract-head-left">
            <span className="tkc-chief-dot">{t("chat:chief.shortMark")}</span>
            <span className="tkc-contract-title">{t("work:createV2.contractTitle")}</span>
            <label className="tkc-auto-title-chip">
              <span className="tkc-auto-title-prefix">{t("work:createV2.titlePrefix")}</span>
              <input
                type="text"
                className="tkc-auto-title-input"
                value={title}
                placeholder={t("work:create.titlePlaceholder")}
                onChange={(e) => onChangeTitle(e.target.value)}
                onCompositionStart={titleIme.onCompositionStart}
                onCompositionEnd={titleIme.onCompositionEnd}
                onKeyDown={titleIme.onKeyDown}
              />
            </label>
          </div>

          <div className="tkc-contract-actions">
            <button
              type="button"
              className="tkc-subtle-link"
              onClick={onReExtractContract}
            >
              {t("work:createV2.reExtractBtn")}
            </button>
            <span className="tkc-vsep is-sm" aria-hidden="true" />
            <button
              type="button"
              className="tkc-subtle-link is-dark"
              onClick={addContractItem}
            >
              {t("work:createV2.addContractBtn")}
            </button>
          </div>
        </div>

        <div className="tkc-contract-rows">
          {contractItems.map((item) => {
            if (item.kind === "gap") {
              const isEditing = editingGapId === item.id;
              return (
                <div key={item.id} className="tkc-gap-card">
                  <span className="tkc-tag is-gap">{t("work:createV2.tagGap")}</span>
                  <div className="tkc-gap-body">
                    {isEditing ? (
                      <input
                        type="text"
                        className="tkc-contract-inline-input"
                        autoFocus
                        value={item.defaultHint || item.text}
                        onChange={(e) =>
                          updateContractItem(item.id, { defaultHint: e.target.value })
                        }
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            updateContractItem(item.id, {
                              kind: "accept",
                              text: (item.defaultHint || item.text).trim() || item.text,
                            });
                            setEditingGapId(null);
                          }
                        }}
                        onBlur={() => setEditingGapId(null)}
                      />
                    ) : (
                      <>
                        <div className="tkc-gap-title">{item.text}</div>
                        {item.defaultHint && (
                          <div className="tkc-gap-hint">{item.defaultHint}</div>
                        )}
                      </>
                    )}
                  </div>
                  <button
                    type="button"
                    className="tkc-gap-rewrite-btn"
                    onClick={() => setEditingGapId(isEditing ? null : item.id)}
                  >
                    {t("work:createV2.rewriteGapBtn")}
                  </button>
                </div>
              );
            }

            return (
              <div key={item.id} className="tkc-contract-row">
                <span className={`tkc-tag is-${item.kind}`}>
                  {item.kind === "goal"
                    ? t("work:createV2.tagGoal")
                    : t("work:createV2.tagAccept")}
                </span>
                <input
                  type="text"
                  className="tkc-contract-inline-input"
                  value={item.text}
                  placeholder={t("work:createV2.newContractPlaceholder")}
                  onChange={(e) => updateContractItem(item.id, { text: e.target.value })}
                />
                <button
                  type="button"
                  className="tkc-row-x"
                  aria-label={t("common:actions.delete")}
                  onClick={() => removeContractItem(item.id)}
                >
                  ×
                </button>
              </div>
            );
          })}
        </div>
      </div>

      {/* Zone C · Horizontal Execution Role Flow */}
      <div className="tkc-flow-zone" ref={flowRef}>
        <div className="tkc-flow-row">
          <span className="tkc-flow-label">{t("work:createV2.stepsTitle")}</span>
          <div className="tkc-flow-chain">
            {stages.map((st, idx) => {
              const primaryUnit = st.units[0];
              const ag = primaryUnit ? agentById.get(primaryUnit.agentId) : undefined;
              const isHighlighted = Boolean(
                primaryUnit && lockedBorrowAgentIds.has(primaryUnit.agentId)
              );
              const isOpen = openStageKey === st.key;
              return (
                <div key={st.key} className="tkc-flow-node-wrap">
                  <div className="tkc-pop-anchor">
                    <button
                      type="button"
                      className={`tkc-stage-pill ${isHighlighted ? "is-locked" : ""} ${isOpen ? "is-open" : ""}`}
                      onClick={() => setOpenStageKey(isOpen ? null : st.key)}
                    >
                      <span>
                        {st.title}
                        {ag ? ` · ${ag.name}` : ""}
                      </span>
                      <ChevronDownIcon size={10.5} />
                    </button>

                    {isOpen && (
                      <div className="tkc-menu tkc-menu-up tkc-stage-pop one-popover-up">
                        <input
                          type="text"
                          className="tkc-stage-pop-title"
                          value={st.title}
                          onChange={(e) => updateStageTitle(st.key, e.target.value)}
                          placeholder={t("work:create.unitTitlePlaceholder")}
                        />
                        <div className="tkc-stage-pop-agents">
                          {allAgents.map((cand) => (
                            <button
                              key={cand.id}
                              type="button"
                              className={`tkc-menu-item ${primaryUnit?.agentId === cand.id ? "active" : ""}`}
                              onClick={() => swapStagePrimaryAgent(st.key, cand.id)}
                            >
                              <AgentAvatar
                                emoji={cand.avatar_emoji}
                                color={cand.avatar_color}
                                size="sm"
                              />
                              <span className="tkc-menu-item-name">{cand.name}</span>
                              {cand.title && (
                                <span className="tkc-menu-item-sub">{cand.title}</span>
                              )}
                            </button>
                          ))}
                        </div>
                        {stages.length > 1 && (
                          <button
                            type="button"
                            className="tkc-menu-item is-danger"
                            onClick={() => removeStage(st.key)}
                          >
                            {t("work:create.removeStage")}
                          </button>
                        )}
                      </div>
                    )}
                  </div>

                  {idx < stages.length - 1 && (
                    <span className="tkc-flow-arrow" aria-hidden="true">
                      →
                    </span>
                  )}
                </div>
              );
            })}

            <button
              type="button"
              className="tkc-stage-add-btn"
              title={t("work:createV2.addStepBtn")}
              aria-label={t("work:createV2.addStepBtn")}
              onClick={addStageStep}
            >
              <PlusIcon size={11.5} />
            </button>
          </div>

          <span className="tkc-flow-hint">{t("work:createV2.clickSwapHint")}</span>
        </div>

        {lockedOwnerSummary && (
          <div className="tkc-binding-note">
            <span className="tkc-binding-dot" aria-hidden="true" />
            <span>
              {t("work:createV2.bindingConfirmNote", {
                owners: lockedOwnerSummary,
                isolation: t(`work:isolation.${isolation}`),
              })}
            </span>
          </div>
        )}

        <div className="tkc-summary-foot-row">
          <span className="tkc-summary-meta">{metaParts.join("  ·  ")}</span>
          <button
            type="button"
            className="tkc-adv-inline-btn"
            onClick={() => setAdvancedOpen((v) => !v)}
          >
            <ChevronRightIcon
              size={11}
              className={`tk-detail-brief-chevron ${advancedOpen ? "is-open" : ""}`}
            />
            <span>{t("work:createV2.advancedToggle")}</span>
          </button>
        </div>

        {advancedOpen && (
          <div className="tkc-adv-drawer one-accordion-down">
            <StagePipelineEditor
              stages={stages}
              onChange={onChangeStages}
              roomMembers={roomMembers}
              allAgents={allAgents}
              wsOptions={wsOptions}
              defaultWorkspaceId={defaultWorkspaceId}
              defaultWorkspaceName={defaultWorkspaceName}
              defaultCwd={defaultCwd}
              resolveWsCwd={resolveWsCwd}
              driverInfoByCwd={driverInfoByCwd}
              onPickFolder={onPickFolder}
              skippedPlanningMembers={skippedPlanningMembers}
              onIncludePlanningStage={onIncludePlanningStage}
              canResetFromRoster={canResetFromRoster}
              onResetFromRoster={onResetFromRoster}
            />
          </div>
        )}
      </div>
    </div>
  );
};
