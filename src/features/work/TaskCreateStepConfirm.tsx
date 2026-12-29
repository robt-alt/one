import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import {
  createDraftStage,
  createDraftUnit,
  type DraftStage,
  type DraftUnit,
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
  HumanSharedAgentOffer,
  IsolationMode,
  ProjectDoc,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { ChevronDownIcon, ChevronRightIcon, PlusIcon } from "@/shared/ui/Icons";
import type { SelectOption } from "@/shared/ui/Select";
import { normalizeAgentRoleKey } from "@/shared/utils/agentRoles";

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

interface ActiveUnitPopover {
  stageKey: string;
  unitKey: string;
}

/**
 * 01-G · 新建任务 ② 确认拆解 (1:1 Penpot parametric alignment):
 * - Zone A: Anchored verbatim `原话` strip with `修改原话 ›`
 * - Zone B: `结构化任务契约` (inline title chip + `目标` / `验收` / amber `待补` rows)
 * - Zone C: Roster-Aware Execution Flow (serial stages `→` + parallel specialist groups + borrowed lock + on-demand dynamic spawn `动态补位`)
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
  const [openUnit, setOpenUnit] = useState<ActiveUnitPopover | null>(null);
  const [popMode, setPopMode] = useState<"roster" | "spawn">("roster");
  const [spawnNameDraft, setSpawnNameDraft] = useState("");
  const [spawnSpecDraft, setSpawnSpecDraft] = useState("");
  const [editingGapId, setEditingGapId] = useState<string | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const activeUnitAnchorRef = useRef<HTMLDivElement | null>(null);
  const closePopover = useCallback(() => {
    setOpenUnit(null);
    setPopMode("roster");
  }, []);
  useDismissibleLayer(activeUnitAnchorRef, openUnit !== null, closePopover);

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

  const sharedOffers = useMemo(() => {
    const out: Array<{ member: HumanMember; offer: HumanSharedAgentOffer }> = [];
    for (const member of humanMembers) {
      if (member.isSelf) continue;
      for (const offer of member.sharedAgents || []) {
        if (offer.allowClone || offer.allowFull) {
          out.push({ member, offer });
        }
      }
    }
    return out;
  }, [humanMembers]);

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

  const dynamicSpawnCount = useMemo(
    () => stages.flatMap((st) => st.units).filter((u) => Boolean(u.dynamicSpawn)).length,
    [stages]
  );

  const lockedOwnerSummary = useMemo(() => {
    const names = Array.from(
      new Set(
        stages
          .flatMap((st) =>
            st.units.map((u) => {
              if (u.dynamicSpawn) return `${u.dynamicSpawn.name}（${t("work:createV2.dynamicSpawnBadge")}）`;
              if (u.borrowedMemberName) return `${u.title}（${u.borrowedMemberName}）`;
              return agentById.get(u.agentId)?.name;
            })
          )
          .filter((n): n is string => Boolean(n))
      )
    );
    return names.join("、");
  }, [stages, agentById, t]);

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

  const patchUnit = (stageKey: string, unitKey: string, patch: Partial<DraftUnit>) => {
    onChangeStages((prev) =>
      prev.map((st) => {
        if (st.key !== stageKey) return st;
        const nextUnits = st.units.map((u) => (u.key === unitKey ? { ...u, ...patch } : u));
        return {
          ...st,
          title:
            st.units.length === 1 && patch.title !== undefined
              ? patch.title
              : st.title,
          titleCustomized: st.units.length === 1 && patch.title !== undefined ? true : st.titleCustomized,
          units: nextUnits,
        };
      })
    );
  };

  const removeUnitOrStage = (stageKey: string, unitKey: string) => {
    onChangeStages((prev) => {
      const targetStage = prev.find((st) => st.key === stageKey);
      if (!targetStage) return prev;
      if (targetStage.units.length > 1) {
        return prev.map((st) =>
          st.key === stageKey ? { ...st, units: st.units.filter((u) => u.key !== unitKey) } : st
        );
      }
      if (prev.length <= 1) return prev;
      return prev.filter((st) => st.key !== stageKey);
    });
    closePopover();
  };

  const addParallelUnitToStage = (stageKey: string) => {
    const defaultAgent =
      allAgents.find((a) => normalizeAgentRoleKey(a.title) !== "coordination")?.id ||
      allAgents[0]?.id ||
      "";
    onChangeStages((prev) =>
      prev.map((st) => {
        if (st.key !== stageKey) return st;
        const unit = createDraftUnit({
          title: t("work:create.defaultParallelUnitTitle", { index: st.units.length + 1 }),
          workspaceId: defaultWorkspaceId,
          targetCwd: defaultCwd,
          agentId: defaultAgent,
        });
        return { ...st, units: [...st.units, unit] };
      })
    );
  };

  const addStageStep = () => {
    const defaultAgent =
      allAgents.find((a) => normalizeAgentRoleKey(a.title) !== "coordination")?.id ||
      allAgents[0]?.id ||
      "";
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

  const openUnitEditor = (stage: DraftStage, unit: DraftUnit) => {
    const isSame = openUnit?.stageKey === stage.key && openUnit?.unitKey === unit.key;
    if (isSame) {
      closePopover();
      return;
    }
    setOpenUnit({ stageKey: stage.key, unitKey: unit.key });
    if (unit.dynamicSpawn) {
      setPopMode("spawn");
      setSpawnNameDraft(unit.dynamicSpawn.name);
      setSpawnSpecDraft(unit.dynamicSpawn.specialty);
    } else {
      setPopMode("roster");
      setSpawnNameDraft(unit.title || stage.title);
      setSpawnSpecDraft("");
    }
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

      {/* Zone C · Roster-Aware Execution Role Flow (Supports Parallel Units & Dynamic Spawn) */}
      <div className="tkc-flow-zone">
        <div className="tkc-flow-row">
          <span className="tkc-flow-label">{t("work:createV2.stepsTitle")}</span>
          <div className="tkc-flow-chain">
            {stages.map((st, stageIdx) => {
              const isParallelStage = st.units.length > 1;
              return (
                <div key={st.key} className="tkc-flow-node-wrap">
                  <div className={isParallelStage ? "tkc-parallel-group" : "tkc-single-unit-wrap"}>
                    {st.units.map((unit, uIdx) => {
                      const ag = agentById.get(unit.agentId);
                      const isSpawn = Boolean(unit.dynamicSpawn);
                      const isBorrowed = Boolean(
                        unit.borrowedOfferId || lockedBorrowAgentIds.has(unit.agentId)
                      );
                      const isOpen =
                        openUnit?.stageKey === st.key && openUnit?.unitKey === unit.key;
                      const chipTitle = isParallelStage ? unit.title : st.title;
                      const chipAssignee = isSpawn
                        ? unit.dynamicSpawn?.name || t("work:createV2.dynamicSpawnBadge")
                        : unit.borrowedMemberName
                          ? `${unit.borrowedMemberName}`
                          : ag?.name || "";

                      return (
                        <div
                          key={unit.key}
                          className="tkc-pop-anchor"
                          ref={
                            isOpen
                              ? (el) => {
                                  activeUnitAnchorRef.current = el;
                                }
                              : undefined
                          }
                        >
                          <button
                            type="button"
                            className={`tkc-stage-pill ${
                              isSpawn ? "is-spawn" : isBorrowed ? "is-locked" : ""
                            } ${isOpen ? "is-open" : ""}`}
                            onClick={() => openUnitEditor(st, unit)}
                          >
                            <span>
                              {chipTitle}
                              {chipAssignee ? ` · ${chipAssignee}` : ""}
                            </span>
                            {isSpawn && (
                              <span className="tkc-pill-mini-tag is-spawn">
                                {t("work:createV2.dynamicSpawnShortTag")}
                              </span>
                            )}
                            {unit.targetSubdir?.trim() && (
                              <span className="tkc-pill-subdir">{unit.targetSubdir.trim()}</span>
                            )}
                            <ChevronDownIcon size={10.5} />
                          </button>

                          {isParallelStage && uIdx < st.units.length - 1 && (
                            <span className="tkc-parallel-sep" aria-hidden="true">
                              /
                            </span>
                          )}

                          {isOpen && (
                            <div className="tkc-menu tkc-menu-up tkc-stage-pop one-popover-up">
                              <input
                                type="text"
                                className="tkc-stage-pop-title"
                                value={isParallelStage ? unit.title : st.title}
                                onChange={(e) =>
                                  patchUnit(st.key, unit.key, { title: e.target.value })
                                }
                                placeholder={t("work:create.unitTitlePlaceholder")}
                              />

                              <input
                                type="text"
                                className="tkc-stage-pop-subdir"
                                value={unit.targetSubdir || ""}
                                onChange={(e) =>
                                  patchUnit(st.key, unit.key, { targetSubdir: e.target.value })
                                }
                                placeholder={t("work:createV2.unitSubdirPlaceholder")}
                              />

                              <div className="tkc-pop-mode-tabs">
                                <button
                                  type="button"
                                  className={`tkc-pop-mode-btn ${popMode === "roster" ? "active" : ""}`}
                                  onClick={() => setPopMode("roster")}
                                >
                                  {t("work:createV2.popTabRoster")}
                                </button>
                                <button
                                  type="button"
                                  className={`tkc-pop-mode-btn ${popMode === "spawn" ? "active" : ""}`}
                                  onClick={() => setPopMode("spawn")}
                                >
                                  {t("work:createV2.popTabDynamicSpawn")}
                                </button>
                              </div>

                              {popMode === "roster" ? (
                                <div className="tkc-stage-pop-agents">
                                  {allAgents
                                    .filter(
                                      (cand) => normalizeAgentRoleKey(cand.title) !== "coordination"
                                    )
                                    .map((cand) => {
                                      const spec = cand.role_prompt?.trim()
                                        ? cand.role_prompt.trim().split(/\r?\n/)[0].slice(0, 26)
                                        : cand.title;
                                      return (
                                        <button
                                          key={cand.id}
                                          type="button"
                                          className={`tkc-menu-item ${
                                            !unit.dynamicSpawn && unit.agentId === cand.id
                                              ? "active"
                                              : ""
                                          }`}
                                          onClick={() => {
                                            patchUnit(st.key, unit.key, {
                                              agentId: cand.id,
                                              dynamicSpawn: undefined,
                                              borrowedOfferId: undefined,
                                              borrowedMemberName: undefined,
                                            });
                                            closePopover();
                                          }}
                                        >
                                          <AgentAvatar
                                            emoji={cand.avatar_emoji}
                                            color={cand.avatar_color}
                                            size="sm"
                                          />
                                          <span className="tkc-menu-item-col">
                                            <span className="tkc-menu-item-name">{cand.name}</span>
                                            {spec && (
                                              <span className="tkc-menu-item-desc">{spec}</span>
                                            )}
                                          </span>
                                        </button>
                                      );
                                    })}

                                  {sharedOffers.length > 0 && (
                                    <>
                                      <div className="tkc-menu-head">
                                        {t("work:createV2.sharedOffersMenuHead")}
                                      </div>
                                      {sharedOffers.map(({ member, offer }) => (
                                        <button
                                          key={`${member.id}:${offer.id}`}
                                          type="button"
                                          className={`tkc-menu-item ${
                                            unit.borrowedOfferId === offer.id ? "active" : ""
                                          }`}
                                          onClick={() => {
                                            patchUnit(st.key, unit.key, {
                                              borrowedOfferId: offer.id,
                                              borrowedMemberName: `${member.name}·${offer.name}`,
                                              borrowedMode: offer.allowClone ? "clone" : "full",
                                              dynamicSpawn: undefined,
                                            });
                                            closePopover();
                                          }}
                                        >
                                          <AgentAvatar
                                            emoji={offer.avatarEmoji}
                                            color={offer.avatarColor}
                                            size="sm"
                                          />
                                          <span className="tkc-menu-item-col">
                                            <span className="tkc-menu-item-name">
                                              {offer.name} · {member.name}
                                            </span>
                                            {offer.description && (
                                              <span className="tkc-menu-item-desc">
                                                {offer.description}
                                              </span>
                                            )}
                                          </span>
                                        </button>
                                      ))}
                                    </>
                                  )}
                                </div>
                              ) : (
                                <div className="tkc-spawn-form">
                                  <div className="tkc-spawn-hint">
                                    {t("work:createV2.dynamicSpawnExplain")}
                                  </div>
                                  <input
                                    type="text"
                                    className="tkc-stage-pop-title"
                                    value={spawnNameDraft}
                                    onChange={(e) => setSpawnNameDraft(e.target.value)}
                                    placeholder={t("work:createV2.spawnNamePlaceholder")}
                                  />
                                  <textarea
                                    className="tkc-spawn-textarea"
                                    rows={2}
                                    value={spawnSpecDraft}
                                    onChange={(e) => setSpawnSpecDraft(e.target.value)}
                                    placeholder={t("work:createV2.spawnSpecPlaceholder")}
                                  />
                                  <button
                                    type="button"
                                    className="tkc-spawn-apply-btn"
                                    disabled={!spawnNameDraft.trim()}
                                    onClick={() => {
                                      patchUnit(st.key, unit.key, {
                                        dynamicSpawn: {
                                          name: spawnNameDraft.trim(),
                                          roleKey: st.roleKey,
                                          specialty: spawnSpecDraft.trim(),
                                        },
                                        borrowedOfferId: undefined,
                                        borrowedMemberName: undefined,
                                      });
                                      closePopover();
                                    }}
                                  >
                                    {t("work:createV2.applyDynamicSpawnBtn")}
                                  </button>
                                </div>
                              )}

                              <div className="tkc-menu-divider" />
                              <div className="tkc-stage-pop-foot">
                                <button
                                  type="button"
                                  className="tkc-menu-item"
                                  onClick={() => {
                                    addParallelUnitToStage(st.key);
                                    closePopover();
                                  }}
                                >
                                  <span>{t("work:createV2.addParallelBranchBtn")}</span>
                                </button>
                                {(stages.length > 1 || st.units.length > 1) && (
                                  <button
                                    type="button"
                                    className="tkc-menu-item is-danger"
                                    onClick={() => removeUnitOrStage(st.key, unit.key)}
                                  >
                                    <span>{t("work:create.removeStage")}</span>
                                  </button>
                                )}
                              </div>
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>

                  {stageIdx < stages.length - 1 && (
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
              {dynamicSpawnCount > 0
                ? t("work:createV2.bindingConfirmWithSpawnNote", {
                    owners: lockedOwnerSummary,
                    count: dynamicSpawnCount,
                  })
                : t("work:createV2.bindingConfirmNote", {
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
