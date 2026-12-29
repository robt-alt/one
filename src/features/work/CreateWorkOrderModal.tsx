import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore, type CreateWorkOrderPrefill } from "@/app/store";
import {
  createDraftStage,
  createDraftUnit,
  deriveStagesFromRoster,
  serializeDraftStages,
  validateDraftStages,
  type DraftStage,
  type RosterAgentLike,
} from "@/features/work/pipelinePlanner";
import { TaskCreateStepConfirm } from "@/features/work/TaskCreateStepConfirm";
import { TaskCreateStepInput } from "@/features/work/TaskCreateStepInput";
import {
  deriveTaskContractFromRawInput,
  deriveTaskTitleFromRawInput,
  type TaskContractItem,
  type TaskDraft,
  type TaskDuePreset,
  type TaskExecutionLead,
  type TaskUrgencyLevel,
} from "@/features/work/taskProjection";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer, useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import type {
  ApprovalPolicy,
  DriverDetectionInfo,
  IsolationMode,
} from "@/shared/types/domain";
import {
  BookOpenIcon,
  CheckIcon,
  ChevronRightIcon,
  ExpandDiagonalIcon,
  FolderIcon,
  PaperclipIcon,
} from "@/shared/ui/Icons";
import { buildWorkspaceSelectOptions } from "@/shared/utils/workspaceTree";

interface CreateWorkOrderModalProps {
  prefill?: CreateWorkOrderPrefill;
  onClose: () => void;
}

/**
 * 1:1 Penpot `01-F` (写意图) -> `01-G` (确认拆解) Frameless Task Creation Dialog.
 * Connects both steps through the canonical `TaskDraft` contract so Phase 2 local
 * small-model pre-splitting can feed directly into Step 2 with zero UI refactoring.
 */
export const CreateWorkOrderModal: React.FC<CreateWorkOrderModalProps> = ({
  prefill,
  onClose,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const tab = useAppStore((s) => s.tab);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const agentSquads = useAppStore((s) => s.agentSquads);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const rooms = useAppStore((s) => s.rooms);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const taskDrafts = useAppStore((s) => s.taskDrafts);
  const defaultWorkspace = useAppStore((s) => s.settings.default_workspace || s.defaultWorkspace);
  const globalWorkPolicy = useAppStore(
    (s) => s.settings.work_autonomy_policy || "gate_start_and_deliver"
  );
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const selectWorkOrder = useAppStore((s) => s.selectWorkOrder);
  const saveTaskDraft = useAppStore((s) => s.saveTaskDraft);
  const deleteTaskDraft = useAppStore((s) => s.deleteTaskDraft);
  const setTab = useAppStore((s) => s.setTab);
  const setTeamSubView = useAppStore((s) => s.setTeamSubView);
  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const toast = useAppStore((s) => s.toast);

  useEscapeKey(true, onClose);

  const editingDraft = useMemo(
    () => (prefill?.draftId ? taskDrafts.find((d) => d.id === prefill.draftId) || null : null),
    [prefill?.draftId, taskDrafts]
  );

  const effectiveRoomId = prefill?.roomId || editingDraft?.sourceRoomId || "";
  const sourceRoom = effectiveRoomId
    ? rooms.find((r) => r.id === effectiveRoomId) || null
    : null;

  const initialWsId =
    editingDraft?.draft.workspaceId ||
    prefill?.rootWorkspaceId ||
    sourceRoom?.workspace_id ||
    workspaces.find((w) => !w.is_default)?.id ||
    workspaces.find((w) => w.is_default)?.id ||
    workspaces[0]?.id ||
    "";

  const resolveWsCwd = useCallback(
    (wsId: string): string => {
      let cursor = wsId;
      for (let i = 0; i < 16 && cursor; i++) {
        const ws = workspaces.find((w) => w.id === cursor);
        if (!ws) break;
        if (ws.cwd.trim()) return ws.cwd.trim();
        cursor = ws.parent_id;
      }
      return sourceRoom?.cwd || defaultWorkspace || "";
    },
    [workspaces, sourceRoom?.cwd, defaultWorkspace]
  );

  const fromChatProposal = Boolean(prefill?.sourceMsgId || prefill?.sourceDocIds?.length);
  const hasPrefilledGoal = Boolean(
    editingDraft || prefill?.title?.trim() || prefill?.brief?.trim()
  );

  const roomMembers: RosterAgentLike[] = useMemo(() => {
    if (!sourceRoom) return [];
    const adminId = (sourceRoom.admin_agent_id || "").trim();
    return sourceRoom.members.filter((m) => !adminId || m.id !== adminId);
  }, [sourceRoom]);

  const applyBorrowPriorityLocks = useCallback(
    (stages: DraftStage[], wsId: string): DraftStage[] => {
      const activeLocks = borrowedLeases.filter(
        (l) =>
          l.priorityLock &&
          l.workspaceId === wsId &&
          agents.some((a) => a.id === l.agentId)
      );
      if (activeLocks.length === 0) return stages;
      return stages.map((st) => {
        const hit = activeLocks.find((l) => l.roleKey === st.roleKey);
        if (!hit || st.units.length === 0) return st;
        return {
          ...st,
          units: st.units.map((u, idx) => (idx === 0 ? { ...u, agentId: hit.agentId } : u)),
        };
      });
    },
    [borrowedLeases, agents]
  );

  const buildStagesForWorkspace = useCallback(
    (wsId: string, squadId?: string) => {
      const wsName =
        workspaces.find((w) => w.id === wsId)?.name || t("work:create.defaultUnitTitle");
      const cwd = resolveWsCwd(wsId);
      const squad = squadId ? agentSquads.find((s) => s.id === squadId) || null : null;
      const squadMembers = squad
        ? squad.memberAgentIds
            .map((id) => agents.find((a) => a.id === id))
            .filter((a): a is NonNullable<typeof a> => Boolean(a))
            .map((a) => ({
              ...a,
              room_nickname: "",
              display_name: a.name,
              last_seen_msg_id: 0,
              session: {
                provider_session_id: "",
                fork_from_session_id: "",
                turn_count: 0,
                status: "idle",
                last_error: "",
              },
            }))
        : undefined;
      const derived = deriveStagesFromRoster({
        roomMembers: squadMembers && squadMembers.length > 0 ? squadMembers : sourceRoom?.members,
        adminAgentId: squadMembers ? undefined : sourceRoom?.admin_agent_id,
        allAgents: agents,
        defaultWorkspaceId: wsId,
        defaultWorkspaceName: wsName,
        defaultCwd: cwd,
        fromChatProposal,
        suggestedRoles: prefill?.suggestedRoles,
        t,
      });
      return {
        ...derived,
        stages: applyBorrowPriorityLocks(derived.stages, wsId),
      };
    },
    [
      workspaces,
      resolveWsCwd,
      agentSquads,
      agents,
      sourceRoom,
      fromChatProposal,
      prefill?.suggestedRoles,
      t,
      applyBorrowPriorityLocks,
    ]
  );

  const initialSquadId = editingDraft?.draft.squadId || prefill?.squadId || "";

  const initialDerived = useMemo(
    () => buildStagesForWorkspace(initialWsId, initialSquadId),
    // Initialize once on mount so user edits in Step 2 are never overwritten.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  );

  const buildContract = useCallback(
    (raw: string): TaskContractItem[] =>
      deriveTaskContractFromRawInput(raw, {
        defaultAccept: t("work:createV2.defaultAcceptText"),
        gapTitle: t("work:createV2.defaultGapTitle"),
        gapHint: t("work:createV2.defaultGapHint"),
      }),
    [t]
  );

  const [step, setStep] = useState<"input" | "confirm">(hasPrefilledGoal ? "confirm" : "input");
  const [expanded, setExpanded] = useState(false);
  const [continueCreating, setContinueCreating] = useState(false);
  const [docPickerOpen, setDocPickerOpen] = useState(false);
  const docPickerRef = useRef<HTMLDivElement>(null);
  const closeDocPicker = useCallback(() => setDocPickerOpen(false), []);
  useDismissibleLayer(docPickerRef, docPickerOpen, closeDocPicker);

  const [draft, setDraft] = useState<TaskDraft>(() => {
    if (editingDraft) {
      return {
        ...editingDraft.draft,
        urgencyLevel: editingDraft.draft.urgencyLevel || "normal",
        executionLead: editingDraft.draft.executionLead || "chief_auto",
        squadId: editingDraft.draft.squadId || "",
        designatedMemberIds: editingDraft.draft.designatedMemberIds || [],
        contractItems:
          editingDraft.draft.contractItems || buildContract(editingDraft.draft.rawInput),
      };
    }
    const raw = prefill?.brief || prefill?.title || "";
    return {
      rawInput: raw,
      title: prefill?.title || "",
      workspaceId: initialWsId,
      duePreset: "none",
      urgencyLevel: "normal",
      executionLead: initialSquadId ? "manual" : "chief_auto",
      squadId: initialSquadId,
      designatedMemberIds: prefill?.designatedMemberIds || [],
      contractItems: raw ? buildContract(raw) : [],
      selectedDocIds: prefill?.sourceDocIds || [],
      stages: initialDerived.stages,
      isolation: "sandbox",
      policy: globalWorkPolicy,
      draftSource: "rule",
    };
  });

  const [skippedPlanningMembers, setSkippedPlanningMembers] = useState<RosterAgentLike[]>(
    initialDerived.skippedPlanningMembers
  );
  const [driverInfoByCwd, setDriverInfoByCwd] = useState<Record<string, DriverDetectionInfo>>({});
  const probedDirsRef = useRef<Set<string>>(new Set());
  const [submitting, setSubmitting] = useState(false);

  const { pick } = useFolderPicker();

  useEffect(() => {
    const dirs = Array.from(
      new Set(
        draft.stages
          .filter((st) => st.stageKind === "produce" && st.executionMode === "edit_files")
          .flatMap((st) => st.units.map((u) => u.targetCwd.trim()))
          .filter(Boolean)
      )
    );
    for (const dir of dirs) {
      if (probedDirsRef.current.has(dir)) continue;
      probedDirsRef.current.add(dir);
      void ipc
        .detectWorkDriver(dir)
        .then((info) => {
          setDriverInfoByCwd((prev) => ({ ...prev, [dir]: info }));
        })
        .catch(() => {
          probedDirsRef.current.delete(dir);
        });
    }
  }, [draft.stages]);

  const wsOptions = useMemo(() => buildWorkspaceSelectOptions(workspaces), [workspaces]);
  const currentWsName =
    workspaces.find((w) => w.id === draft.workspaceId)?.name ||
    t("common:labels.defaultWorkspace");
  const currentCwd = resolveWsCwd(draft.workspaceId);

  const availableDocs = useMemo(() => {
    const published = projectDocs.filter((d) => d.node_type !== "folder" && d.status !== "draft");
    if (!draft.workspaceId) return published.slice(0, 14);
    const scoped = published.filter((d) => d.root_workspace_id === draft.workspaceId);
    return (scoped.length > 0 ? scoped : published).slice(0, 14);
  }, [projectDocs, draft.workspaceId]);

  const handleWorkspaceChange = (nextWsId: string) => {
    const nextCwd = resolveWsCwd(nextWsId);
    setDraft((prev) => ({
      ...prev,
      workspaceId: nextWsId,
      stages: applyBorrowPriorityLocks(
        prev.stages.map((st) => ({
          ...st,
          units: st.units.map((u) => ({
            ...u,
            workspaceId: nextWsId,
            targetCwd: st.stageKind === "produce" ? nextCwd : u.targetCwd,
          })),
        })),
        nextWsId
      ),
    }));
  };

  const handleSelectExecutionTarget = (lead: TaskExecutionLead, nextSquadId: string) => {
    const next = buildStagesForWorkspace(draft.workspaceId, nextSquadId);
    setDraft((prev) => ({
      ...prev,
      executionLead: lead,
      squadId: nextSquadId,
      stages: next.stages,
    }));
    setSkippedPlanningMembers(next.skippedPlanningMembers);
  };

  const handleToggleDesignatedMember = (memberId: string) => {
    setDraft((prev) => {
      const cur = prev.designatedMemberIds || [];
      const next = cur.includes(memberId)
        ? cur.filter((id) => id !== memberId)
        : [...cur, memberId];
      return { ...prev, designatedMemberIds: next };
    });
  };

  const handleProceedToConfirm = () => {
    const trimmed = draft.rawInput.trim();
    if (!trimmed) {
      toast(t("work:createV2.needRawInput"));
      return;
    }
    setDraft((prev) => ({
      ...prev,
      title:
        prev.title.trim() ||
        deriveTaskTitleFromRawInput(trimmed, t("work:create.defaultUnitTitle")),
      contractItems:
        prev.contractItems && prev.contractItems.length > 0
          ? prev.contractItems
          : buildContract(trimmed),
    }));
    setStep("confirm");
  };

  const handleIncludePlanningStage = () => {
    if (skippedPlanningMembers.length === 0) return;
    const planningStage = createDraftStage({
      roleKey: "planning",
      stageKind: "produce",
      units: skippedPlanningMembers.map((m, idx) =>
        createDraftUnit({
          title:
            skippedPlanningMembers.length > 1
              ? m.display_name ||
                m.name ||
                t("work:create.defaultParallelUnitTitle", { index: idx + 1 })
              : currentWsName,
          workspaceId: draft.workspaceId,
          targetCwd: currentCwd,
          agentId: m.id,
        })
      ),
      t,
    });
    setDraft((prev) => {
      if (prev.stages.some((s) => s.roleKey === "planning")) return prev;
      const researchIdx = prev.stages.findIndex((s) => s.roleKey === "research");
      const insertAt = researchIdx >= 0 ? researchIdx + 1 : 0;
      const nextStages = [...prev.stages];
      nextStages.splice(insertAt, 0, planningStage);
      return { ...prev, stages: nextStages };
    });
  };

  const handleResetFromRoster = () => {
    const next = buildStagesForWorkspace(draft.workspaceId, draft.squadId);
    setDraft((prev) => ({ ...prev, stages: next.stages }));
    setSkippedPlanningMembers(next.skippedPlanningMembers);
  };

  const handlePickFolder = useCallback(
    async (dir: string) => pick(dir || defaultWorkspace, t("work:create.unitDirPlaceholder")),
    [pick, defaultWorkspace, t]
  );

  const handleAttachDirFromFooter = async () => {
    const picked = await handlePickFolder(currentCwd);
    if (!picked) return;
    setDraft((prev) => ({
      ...prev,
      stages: prev.stages.map((st) =>
        st.stageKind === "produce"
          ? { ...st, units: st.units.map((u) => ({ ...u, targetCwd: picked })) }
          : st
      ),
    }));
  };

  const handleSaveAsDraft = () => {
    const finalTitle =
      draft.title.trim() ||
      deriveTaskTitleFromRawInput(draft.rawInput.trim(), t("work:create.defaultUnitTitle"));
    const now = Math.floor(Date.now() / 1000);
    const id = editingDraft?.id || `draft_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
    saveTaskDraft({
      id,
      draft: {
        ...draft,
        title: finalTitle,
      },
      sourceRoomId: effectiveRoomId || undefined,
      sourceMsgId: prefill?.sourceMsgId ?? editingDraft?.sourceMsgId ?? null,
      createdAt: editingDraft?.createdAt || now,
      updatedAt: now,
    });
    toast(t("work:createV2.draftSavedToast", { title: finalTitle }));
    if (tab !== "work") {
      setTab("work");
    }
    onClose();
  };

  const handleDeleteDraft = () => {
    if (!editingDraft) return;
    deleteTaskDraft(editingDraft.id);
    toast(t("work:createV2.draftDeletedToast"));
    onClose();
  };

  const handleSubmit = async () => {
    const finalTitle =
      draft.title.trim() ||
      deriveTaskTitleFromRawInput(draft.rawInput.trim(), t("work:create.defaultUnitTitle"));
    if (!finalTitle) {
      toast(t("work:create.needTitle"));
      return;
    }
    const validationError = validateDraftStages(draft.stages, t);
    if (validationError) {
      toast(validationError);
      return;
    }

    const serializedStages = serializeDraftStages(draft.stages, finalTitle, draft.workspaceId);
    const contractSummary = (draft.contractItems || [])
      .filter((c) => c.kind !== "gap" && c.text.trim())
      .map(
        (c) =>
          `- [${c.kind === "goal" ? t("work:createV2.tagGoal") : t("work:createV2.tagAccept")}] ${c.text.trim()}`
      )
      .join("\n");
    const dueSuffix =
      draft.duePreset !== "none"
        ? `\n\n${t("work:createV2.duePrefix")}${t(`work:createV2.due.${draft.duePreset}`)}`
        : "";
    const composedBrief = [draft.rawInput.trim(), contractSummary].filter(Boolean).join("\n\n") + dueSuffix;

    setSubmitting(true);
    try {
      const created = await ipc.createWorkOrder({
        title: finalTitle,
        brief: composedBrief.trim(),
        root_workspace_id: draft.workspaceId,
        source_room_id: effectiveRoomId,
        source_msg_id: prefill?.sourceMsgId ?? editingDraft?.sourceMsgId ?? null,
        source_doc_ids: draft.selectedDocIds,
        isolation_mode: draft.isolation,
        approval_policy: draft.policy,
        max_rework_rounds: 2,
        stages: serializedStages,
      });
      if (created.status === "pending_approval") {
        await ipc.approveWorkOrder(created.id).catch(() => {});
      }
      if (editingDraft) {
        deleteTaskDraft(editingDraft.id);
      }
      toast(t("work:create.createdToast", { title: created.title }));
      if (continueCreating) {
        const freshStages = buildStagesForWorkspace(draft.workspaceId, draft.squadId);
        setDraft((prev) => ({
          ...prev,
          rawInput: "",
          title: "",
          contractItems: [],
          selectedDocIds: [],
          stages: freshStages.stages,
        }));
        setStep("input");
        return;
      }
      selectWorkOrder(created.id);
      if (!(tab === "messages" && effectiveRoomId)) {
        openWorkOrderInHub(created.id);
      }
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className={`modal-card tkc-modal ${step === "confirm" ? "is-step2" : ""} ${
          expanded ? "is-expanded" : ""
        }`}
        role="dialog"
        aria-modal="true"
      >
        {/* Top Frameless Header (Project › 新建任务 | ❶ 写意图 › ② 确认拆解 | ⤢ ×) */}
        <header className="tkc-header">
          <div className="tkc-header-crumb">
            <FolderIcon size={13.5} className="tkc-crumb-ico" />
            <span className="tkc-crumb-proj">{currentWsName}</span>
            <ChevronRightIcon size={10.5} className="tkc-crumb-chev" />
            <span className="tkc-crumb-title">{t("work:createV2.step1ModalTitle")}</span>
          </div>

          <div className="tkc-header-right">
            <div className="tkc-stepper">
              <button
                type="button"
                className={`tkc-step-btn ${step === "input" ? "is-active" : "is-done"}`}
                onClick={() => setStep("input")}
              >
                <span className="tkc-step-circle">
                  {step === "confirm" ? <CheckIcon size={9.5} /> : "1"}
                </span>
                <span>{t("work:createV2.step1Label")}</span>
              </button>
              <ChevronRightIcon size={10} className="tkc-crumb-chev" />
              <button
                type="button"
                className={`tkc-step-btn ${step === "confirm" ? "is-active" : ""}`}
                disabled={!draft.rawInput.trim() && step === "input"}
                onClick={() => draft.rawInput.trim() && handleProceedToConfirm()}
              >
                <span className="tkc-step-circle">2</span>
                <span>{t("work:createV2.step2Label")}</span>
              </button>
            </div>

            <div className="tkc-header-win-acts">
              <button
                type="button"
                className="tkc-icon-btn"
                title={t("work:createV2.expandTip")}
                aria-label={t("work:createV2.expandTip")}
                onClick={() => setExpanded((v) => !v)}
              >
                <ExpandDiagonalIcon size={13} />
              </button>
              <button
                type="button"
                className="tkc-icon-btn"
                aria-label="Close"
                onClick={onClose}
              >
                ×
              </button>
            </div>
          </div>
        </header>

        {/* Modal Body */}
        <div className="tkc-body">
          {step === "input" ? (
            <TaskCreateStepInput
              title={draft.title}
              rawInput={draft.rawInput}
              workspaceId={draft.workspaceId}
              workspaceName={currentWsName}
              duePreset={draft.duePreset}
              urgencyLevel={draft.urgencyLevel || "normal"}
              executionLead={draft.executionLead || "chief_auto"}
              squadId={draft.squadId || ""}
              designatedMemberIds={draft.designatedMemberIds || []}
              policy={draft.policy}
              isolation={draft.isolation}
              selectedDocIds={draft.selectedDocIds}
              workspaces={workspaces}
              agentSquads={agentSquads}
              humanTeams={humanTeams}
              humanMembers={humanMembers}
              projectDocs={projectDocs}
              onChangeTitle={(title) => setDraft((prev) => ({ ...prev, title }))}
              onChangeRawInput={(rawInput) => setDraft((prev) => ({ ...prev, rawInput }))}
              onChangeWorkspaceId={handleWorkspaceChange}
              onChangeDuePreset={(duePreset: TaskDuePreset) =>
                setDraft((prev) => ({ ...prev, duePreset }))
              }
              onChangeUrgencyLevel={(urgencyLevel: TaskUrgencyLevel) =>
                setDraft((prev) => ({ ...prev, urgencyLevel }))
              }
              onSelectExecutionTarget={handleSelectExecutionTarget}
              onToggleDesignatedMember={handleToggleDesignatedMember}
              onOpenHumanTeamsSetup={() => {
                onClose();
                setActiveHumanTeamId(null);
              }}
              onOpenSquadsSetup={() => {
                onClose();
                setTeamSubView("squads");
              }}
              onChangePolicy={(policy: ApprovalPolicy) =>
                setDraft((prev) => ({ ...prev, policy }))
              }
              onChangeIsolation={(isolation: IsolationMode) =>
                setDraft((prev) => ({ ...prev, isolation }))
              }
              onToggleDocId={(docId) =>
                setDraft((prev) => ({
                  ...prev,
                  selectedDocIds: prev.selectedDocIds.includes(docId)
                    ? prev.selectedDocIds.filter((id) => id !== docId)
                    : [...prev.selectedDocIds, docId],
                }))
              }
              onNext={handleProceedToConfirm}
            />
          ) : (
            <TaskCreateStepConfirm
              rawInput={draft.rawInput}
              title={draft.title}
              contractItems={draft.contractItems || []}
              stages={draft.stages}
              isolation={draft.isolation}
              policy={draft.policy}
              urgencyLevel={draft.urgencyLevel || "normal"}
              designatedMemberIds={draft.designatedMemberIds || []}
              humanMembers={humanMembers}
              borrowedLeases={borrowedLeases}
              selectedDocIds={draft.selectedDocIds}
              projectDocs={projectDocs}
              roomMembers={roomMembers}
              allAgents={agents}
              wsOptions={wsOptions}
              defaultWorkspaceId={draft.workspaceId}
              defaultWorkspaceName={currentWsName}
              defaultCwd={currentCwd}
              resolveWsCwd={resolveWsCwd}
              driverInfoByCwd={driverInfoByCwd}
              onPickFolder={handlePickFolder}
              skippedPlanningMembers={skippedPlanningMembers}
              canResetFromRoster={initialDerived.usedRoomRoster}
              onEditVerbatim={() => setStep("input")}
              onChangeTitle={(title) => setDraft((prev) => ({ ...prev, title }))}
              onChangeContractItems={(contractItems) =>
                setDraft((prev) => ({ ...prev, contractItems }))
              }
              onReExtractContract={() =>
                setDraft((prev) => ({
                  ...prev,
                  contractItems: buildContract(prev.rawInput),
                }))
              }
              onChangeStages={(updater) =>
                setDraft((prev) => ({
                  ...prev,
                  stages: typeof updater === "function" ? updater(prev.stages) : updater,
                }))
              }
              onIncludePlanningStage={handleIncludePlanningStage}
              onResetFromRoster={handleResetFromRoster}
              onSubmit={() => void handleSubmit()}
            />
          )}
        </div>

        {/* Footer Bar */}
        <footer className="tkc-footer">
          {step === "input" ? (
            <>
              <div className="tkc-footer-left">
                <button
                  type="button"
                  className="tkc-tool-icon-btn"
                  title={t("work:createV2.attachFileTip")}
                  aria-label={t("work:createV2.attachFileTip")}
                  onClick={() => void handleAttachDirFromFooter()}
                >
                  <PaperclipIcon size={14} />
                </button>
                <div className="tkc-pop-anchor" ref={docPickerRef}>
                  <button
                    type="button"
                    className={`tkc-cite-btn ${docPickerOpen ? "is-open" : ""}`}
                    onClick={() => setDocPickerOpen((v) => !v)}
                  >
                    {t("work:createV2.attachDocBtn")}
                  </button>
                  {docPickerOpen && (
                    <div className="tkc-menu tkc-menu-up tkc-menu-scroll tkc-menu-wide one-popover-up">
                      {availableDocs.length === 0 ? (
                        <div className="tkc-menu-empty">{t("common:search.emptyMatch")}</div>
                      ) : (
                        availableDocs.map((doc) => {
                          const picked = draft.selectedDocIds.includes(doc.id);
                          return (
                            <button
                              key={doc.id}
                              type="button"
                              className={`tkc-menu-item ${picked ? "active" : ""}`}
                              onClick={() => {
                                setDraft((prev) => ({
                                  ...prev,
                                  selectedDocIds: prev.selectedDocIds.includes(doc.id)
                                    ? prev.selectedDocIds.filter((id) => id !== doc.id)
                                    : [...prev.selectedDocIds, doc.id],
                                }));
                                closeDocPicker();
                              }}
                            >
                              <BookOpenIcon size={12.5} />
                              <span className="tkc-menu-item-name">{doc.title}</span>
                            </button>
                          );
                        })
                      )}
                    </div>
                  )}
                </div>
              </div>

              <div className="tkc-footer-right">
                <button
                  type="button"
                  className="tkc-cta-btn"
                  disabled={!draft.rawInput.trim()}
                  onClick={handleProceedToConfirm}
                >
                  {t("work:createV2.nextStepBtn")}
                </button>
              </div>
            </>
          ) : (
            <>
              <div className="tkc-footer-left">
                <button
                  type="button"
                  className="tkc-sec-btn"
                  disabled={submitting}
                  onClick={() => setStep("input")}
                >
                  {t("work:createV2.prevStepBtn")}
                </button>
                {editingDraft && (
                  <button
                    type="button"
                    className="btn btn-danger-ghost btn-sm"
                    disabled={submitting}
                    onClick={handleDeleteDraft}
                  >
                    {t("work:createV2.deleteDraftBtn")}
                  </button>
                )}
              </div>

              <div className="tkc-footer-right">
                <label className="tkc-continue-toggle">
                  <button
                    type="button"
                    role="switch"
                    aria-checked={continueCreating}
                    className={`one-toggle ${continueCreating ? "is-on" : ""}`}
                    onClick={() => setContinueCreating((v) => !v)}
                  >
                    <span className="one-toggle-knob" />
                  </button>
                  <span>{t("work:createV2.continueCreateLabel")}</span>
                </label>

                <button
                  type="button"
                  className="tkc-sec-btn"
                  disabled={submitting}
                  onClick={handleSaveAsDraft}
                >
                  {editingDraft
                    ? t("work:createV2.updateDraftBtn")
                    : t("work:createV2.saveDraftBtn")}
                </button>

                <button
                  type="button"
                  className="tkc-cta-btn"
                  disabled={submitting}
                  onClick={() => void handleSubmit()}
                >
                  {t("work:createV2.launchNowBtn")}
                </button>
              </div>
            </>
          )}
        </footer>
      </div>
    </div>
  );
};
