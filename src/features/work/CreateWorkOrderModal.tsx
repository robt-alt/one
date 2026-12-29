import { useCallback, useMemo, useRef, useState } from "react";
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
} from "@/features/work/pipelinePlanner";
import {
  TaskCreateStepInput,
  type ExecutionTargetSelection,
} from "@/features/work/TaskCreateStepInput";
import {
  deriveTaskTitleFromRawInput,
  type TaskDraft,
  type TaskDuePreset,
  type TaskExecutionMode,
  type TaskUrgencyLevel,
} from "@/features/work/taskProjection";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer, useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import type { ApprovalPolicy, IsolationMode } from "@/shared/types/domain";
import {
  BookOpenIcon,
  ChevronRightIcon,
  ExpandDiagonalIcon,
  FolderIcon,
  PaperclipIcon,
} from "@/shared/ui/Icons";
import { normalizeAgentRoleKey } from "@/shared/utils/agentRoles";

interface CreateWorkOrderModalProps {
  prefill?: CreateWorkOrderPrefill;
  onClose: () => void;
}

/**
 * Single-step frameless Task Creation Dialog:
 * Capture intent + assignee (`指派给` owner + AI/squad or leave blank for teammates) + metadata pills,
 * then create or save draft in 1 click. Real roster-aware task breakdown runs asynchronously under Chief
 * after creation instead of interrupting authoring with a manual breakdown screen.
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

  const [assigneePickerOpen, setAssigneePickerOpen] = useState(
    Boolean(prefill?.initialPickerMode)
  );

  useEscapeKey(!assigneePickerOpen, onClose);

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
    // Initialize once on mount so user changes are never overwritten.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  );

  const [expanded, setExpanded] = useState(false);
  const [continueCreating, setContinueCreating] = useState(false);
  const [docPickerOpen, setDocPickerOpen] = useState(false);
  const docPickerRef = useRef<HTMLDivElement>(null);
  const closeDocPicker = useCallback(() => setDocPickerOpen(false), []);
  useDismissibleLayer(docPickerRef, docPickerOpen, closeDocPicker);

  const [draft, setDraft] = useState<TaskDraft>(() => {
    if (editingDraft) {
      const legacyMode: TaskExecutionMode =
        editingDraft.draft.executionMode ||
        (editingDraft.draft.squadId ? "squad" : "chief_auto");
      return {
        ...editingDraft.draft,
        urgencyLevel: editingDraft.draft.urgencyLevel || "normal",
        executionLead: editingDraft.draft.executionLead || "chief_auto",
        executionMode: legacyMode,
        humanOwnerMemberId: editingDraft.draft.humanOwnerMemberId || "",
        squadId: editingDraft.draft.squadId || "",
        singleAgentId: editingDraft.draft.singleAgentId || "",
        borrowOfferId: editingDraft.draft.borrowOfferId || "",
        borrowMemberId: editingDraft.draft.borrowMemberId || "",
        designatedMemberIds: editingDraft.draft.designatedMemberIds || [],
        contractItems: editingDraft.draft.contractItems || [],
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
      executionMode: initialSquadId ? "squad" : "chief_auto",
      humanOwnerMemberId: "",
      squadId: initialSquadId,
      singleAgentId: "",
      borrowOfferId: "",
      borrowMemberId: "",
      designatedMemberIds: prefill?.designatedMemberIds || [],
      contractItems: [],
      selectedDocIds: prefill?.sourceDocIds || [],
      stages: initialDerived.stages,
      isolation: "sandbox",
      policy: globalWorkPolicy,
      draftSource: "rule",
    };
  });

  const [submitting, setSubmitting] = useState(false);

  const { pick } = useFolderPicker();

  const currentWsName =
    workspaces.find((w) => w.id === draft.workspaceId)?.name ||
    t("common:labels.defaultWorkspace");
  const currentCwd = resolveWsCwd(draft.workspaceId);

  const activeHumanOwner = useMemo(
    () =>
      draft.executionMode === "human_member" && draft.humanOwnerMemberId
        ? humanMembers.find((m) => m.id === draft.humanOwnerMemberId) || null
        : null,
    [draft.executionMode, draft.humanOwnerMemberId, humanMembers]
  );
  const isHumanDirect = Boolean(activeHumanOwner);
  const hasContent = Boolean(draft.rawInput.trim() || draft.title.trim());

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

  const handleSelectExecutionTarget = (sel: ExecutionTargetSelection) => {
    const wsName =
      workspaces.find((w) => w.id === draft.workspaceId)?.name || t("work:create.defaultUnitTitle");
    const cwd = resolveWsCwd(draft.workspaceId);

    if (sel.mode === "human_member" && sel.humanOwnerMemberId) {
      setDraft((prev) => ({
        ...prev,
        executionLead: "manual",
        executionMode: "human_member",
        humanOwnerMemberId: sel.humanOwnerMemberId,
        squadId: "",
        singleAgentId: "",
        borrowOfferId: "",
        borrowMemberId: "",
        designatedMemberIds: (prev.designatedMemberIds || []).filter(
          (id) => id !== sel.humanOwnerMemberId
        ),
      }));
      return;
    }

    if (sel.mode === "single_agent" && sel.singleAgentId) {
      const targetAgent = agents.find((a) => a.id === sel.singleAgentId);
      const singleStage = createDraftStage({
        roleKey: "execution",
        stageKind: "produce",
        title: targetAgent?.title || t("work:create.defaultUnitTitle"),
        titleCustomized: true,
        units: [
          createDraftUnit({
            title: targetAgent?.name || wsName,
            workspaceId: draft.workspaceId,
            targetCwd: cwd,
            agentId: sel.singleAgentId,
          }),
        ],
        t,
      });
      setDraft((prev) => ({
        ...prev,
        executionLead: "manual",
        executionMode: "single_agent",
        humanOwnerMemberId: "",
        squadId: "",
        singleAgentId: sel.singleAgentId,
        borrowOfferId: "",
        borrowMemberId: "",
        stages: [singleStage],
      }));
      return;
    }

    if (sel.mode === "borrow_offer" && sel.borrowOfferId) {
      const member = humanMembers.find((m) => m.id === sel.borrowMemberId);
      const offer = member?.sharedAgents.find((o) => o.id === sel.borrowOfferId);
      const fallbackAgentId =
        agents.find((a) => normalizeAgentRoleKey(a.title) !== "coordination")?.id ||
        agents[0]?.id ||
        "";
      const borrowStage = createDraftStage({
        roleKey: "execution",
        stageKind: "produce",
        title: offer?.name || t("work:create.defaultUnitTitle"),
        titleCustomized: true,
        units: [
          createDraftUnit({
            title: offer?.name || wsName,
            workspaceId: draft.workspaceId,
            targetCwd: cwd,
            agentId: fallbackAgentId,
            borrowedOfferId: sel.borrowOfferId,
            borrowedMemberName: member ? `${member.name}·${offer?.name || ""}` : offer?.name,
            borrowedMode: sel.borrowMode || "clone",
          }),
        ],
        t,
      });
      setDraft((prev) => ({
        ...prev,
        executionLead: "manual",
        executionMode: "borrow_offer",
        humanOwnerMemberId: "",
        squadId: "",
        singleAgentId: "",
        borrowOfferId: sel.borrowOfferId,
        borrowMemberId: sel.borrowMemberId || "",
        borrowMode: sel.borrowMode || "clone",
        stages: [borrowStage],
      }));
      return;
    }

    const nextSquadId = sel.mode === "squad" ? sel.squadId || "" : "";
    const next = buildStagesForWorkspace(draft.workspaceId, nextSquadId);
    setDraft((prev) => ({
      ...prev,
      executionLead: sel.mode === "chief_auto" ? "chief_auto" : "manual",
      executionMode: sel.mode,
      humanOwnerMemberId: "",
      squadId: nextSquadId,
      singleAgentId: "",
      borrowOfferId: "",
      borrowMemberId: "",
      stages: next.stages,
    }));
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
    const trimmedRaw = draft.rawInput.trim();
    if (!trimmedRaw && !draft.title.trim()) {
      toast(t("work:createV2.needRawInput"));
      return;
    }
    const finalTitle =
      draft.title.trim() ||
      deriveTaskTitleFromRawInput(trimmedRaw, t("work:create.defaultUnitTitle"));
    if (!finalTitle) {
      toast(t("work:create.needTitle"));
      return;
    }

    const fallbackAgentId =
      agents.find((a) => normalizeAgentRoleKey(a.title) !== "coordination")?.id ||
      agents[0]?.id ||
      "";

    const effectiveMode = isHumanDirect ? "human_member" : draft.executionMode || "chief_auto";
    const isBackendChiefPlanned =
      effectiveMode === "chief_auto" || effectiveMode === "squad";

    let serializedStages: ReturnType<typeof serializeDraftStages>;
    if (isHumanDirect || isBackendChiefPlanned) {
      // Human handoff stays stage-less; `chief_auto` / `squad` delegate DAG planning & dynamic
      // specialist instantiation to the backend strong-model Roster-Aware planner.
      serializedStages = [];
    } else {
      const validationError = validateDraftStages(draft.stages, t);
      if (validationError) {
        toast(validationError);
        return;
      }
      serializedStages = serializeDraftStages(
        draft.stages,
        finalTitle,
        draft.workspaceId,
        fallbackAgentId
      );
    }

    const dueSuffix =
      draft.duePreset !== "none"
        ? `\n\n${t("work:createV2.duePrefix")}${t(`work:createV2.due.${draft.duePreset}`)}`
        : "";
    const composedBrief = (trimmedRaw || finalTitle) + dueSuffix;
    const initialTaskMeta: Record<string, unknown> = {
      duePreset: draft.duePreset,
      urgencyLevel: draft.urgencyLevel || "normal",
      designatedMemberIds: (draft.designatedMemberIds || []).filter(
        (id) => id !== activeHumanOwner?.id
      ),
    };
    if (draft.duePreset !== "none") {
      initialTaskMeta.expectedTimeLabel = t(`work:createV2.due.${draft.duePreset}`);
    }
    if (activeHumanOwner) {
      initialTaskMeta.humanOwnerMemberId = activeHumanOwner.id;
      initialTaskMeta.humanOwnerName = activeHumanOwner.name;
    }
    if (!isHumanDirect && draft.squadId) {
      initialTaskMeta.squadId = draft.squadId;
      const pickedSquad = agentSquads.find((s) => s.id === draft.squadId);
      if (pickedSquad && pickedSquad.memberAgentIds.length > 0) {
        initialTaskMeta.squadAgentIds = pickedSquad.memberAgentIds;
      }
    }

    if (draft.selectedDocIds.length > 0) {
      const citations = draft.selectedDocIds.map((docId) => {
        if (prefill?.docCitation && prefill.docCitation.docId === docId) {
          return {
            docId,
            docVersion: prefill.docCitation.docVersion,
            ...(prefill.docCitation.quote ? { quote: prefill.docCitation.quote.slice(0, 320) } : {}),
          };
        }
        const matched = projectDocs.find((d) => d.id === docId);
        return {
          docId,
          docVersion: matched?.version ?? 1,
        };
      });
      initialTaskMeta.docCitations = citations;
    }

    setSubmitting(true);
    try {
      const created = await ipc.createWorkOrder({
        title: finalTitle,
        brief: composedBrief.trim() || finalTitle,
        root_workspace_id: draft.workspaceId,
        source_room_id: effectiveRoomId,
        source_msg_id: prefill?.sourceMsgId ?? editingDraft?.sourceMsgId ?? null,
        source_doc_ids: draft.selectedDocIds,
        isolation_mode: isHumanDirect ? "in_place" : draft.isolation,
        approval_policy: isHumanDirect ? "supervised" : draft.policy,
        max_rework_rounds: 2,
        execution_mode: effectiveMode,
        raw_input: trimmedRaw || finalTitle,
        task_meta: initialTaskMeta,
        stages: serializedStages,
      });
      // Explicit single-agent / borrow launches approve immediately; pure human handoff stays
      // queued, and `chief_auto` / `squad` auto-launch once backend planning materializes stages.
      if (!isHumanDirect && !isBackendChiefPlanned && created.status === "pending_approval") {
        await ipc.approveWorkOrder(created.id).catch(() => {});
      }
      if (editingDraft) {
        deleteTaskDraft(editingDraft.id);
      }
      toast(
        isHumanDirect && activeHumanOwner
          ? t("work:createV2.humanAssignedToast", { name: activeHumanOwner.name })
          : t("work:create.createdToast", { title: created.title })
      );
      if (continueCreating) {
        setDraft((prev) => ({
          ...prev,
          rawInput: "",
          title: "",
          selectedDocIds: [],
          stages:
            prev.executionMode === "chief_auto" || prev.executionMode === "squad"
              ? buildStagesForWorkspace(prev.workspaceId, prev.squadId).stages
              : prev.stages,
        }));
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
        className={`modal-card tkc-modal ${expanded ? "is-expanded" : ""}`}
        role="dialog"
        aria-modal="true"
      >
        {/* Top Frameless Header (Project › 新建任务 | ⤢ ×) */}
        <header className="tkc-header">
          <div className="tkc-header-crumb">
            <FolderIcon size={13.5} className="tkc-crumb-ico" />
            <span className="tkc-crumb-proj">{currentWsName}</span>
            <ChevronRightIcon size={10.5} className="tkc-crumb-chev" />
            <span className="tkc-crumb-title">{t("work:createV2.step1ModalTitle")}</span>
          </div>

          <div className="tkc-header-right">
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
          <TaskCreateStepInput
            title={draft.title}
            rawInput={draft.rawInput}
            workspaceId={draft.workspaceId}
            workspaceName={currentWsName}
            duePreset={draft.duePreset}
            urgencyLevel={draft.urgencyLevel || "normal"}
            executionMode={draft.executionMode || "chief_auto"}
            humanOwnerMemberId={draft.humanOwnerMemberId || ""}
            squadId={draft.squadId || ""}
            singleAgentId={draft.singleAgentId || ""}
            borrowOfferId={draft.borrowOfferId || ""}
            borrowMemberId={draft.borrowMemberId || ""}
            policy={draft.policy}
            isolation={draft.isolation}
            selectedDocIds={draft.selectedDocIds}
            workspaces={workspaces}
            agents={agents}
            agentSquads={agentSquads}
            borrowedLeases={borrowedLeases}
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
            initialPickerFocus={prefill?.initialPickerMode ?? null}
            onPickerOpenChange={setAssigneePickerOpen}
            onNext={() => void handleSubmit()}
          />
        </div>

        {/* Single-Step Footer Bar */}
        <footer className="tkc-footer">
          <div className="tkc-footer-left">
            {!isHumanDirect && (
              <button
                type="button"
                className="tkc-tool-icon-btn"
                title={t("work:createV2.attachFileTip")}
                aria-label={t("work:createV2.attachFileTip")}
                onClick={() => void handleAttachDirFromFooter()}
              >
                <PaperclipIcon size={14} />
              </button>
            )}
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
              disabled={submitting || !hasContent}
              onClick={handleSaveAsDraft}
            >
              {editingDraft
                ? t("work:createV2.updateDraftBtn")
                : t("work:createV2.saveDraftBtn")}
            </button>

            <button
              type="button"
              className="tkc-cta-btn"
              disabled={submitting || !hasContent}
              onClick={() => void handleSubmit()}
            >
              {isHumanDirect
                ? activeHumanOwner
                  ? t("work:createV2.assignToHumanBtn", { name: activeHumanOwner.name })
                  : t("work:createV2.assignToHumanFallbackBtn")
                : t("work:createV2.launchNowBtn")}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
};
