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
import { StagePipelineEditor } from "@/features/work/StagePipelineEditor";
import { ipc } from "@/shared/api/ipcClient";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  ApprovalPolicy,
  DriverDetectionInfo,
  IsolationMode,
} from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import { buildWorkspaceSelectOptions } from "@/shared/utils/workspaceTree";

interface CreateWorkOrderModalProps {
  prefill?: CreateWorkOrderPrefill;
  onClose: () => void;
}

export const CreateWorkOrderModal: React.FC<CreateWorkOrderModalProps> = ({
  prefill,
  onClose,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const tab = useAppStore((s) => s.tab);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const rooms = useAppStore((s) => s.rooms);
  const defaultWorkspace = useAppStore((s) => s.settings.default_workspace || s.defaultWorkspace);
  const globalWorkPolicy = useAppStore(
    (s) => s.settings.work_autonomy_policy || "gate_start_and_deliver"
  );
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const selectWorkOrder = useAppStore((s) => s.selectWorkOrder);
  const toast = useAppStore((s) => s.toast);

  const sourceRoom = prefill?.roomId
    ? rooms.find((r) => r.id === prefill.roomId) || null
    : null;

  const initialWsId =
    prefill?.rootWorkspaceId ||
    sourceRoom?.workspace_id ||
    workspaces.find((w) => w.is_default)?.id ||
    workspaces[0]?.id ||
    "";

  const initialWsName =
    workspaces.find((w) => w.id === initialWsId)?.name || t("work:create.defaultUnitTitle");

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

  const initialCwd = resolveWsCwd(initialWsId);
  const fromChatProposal = Boolean(prefill?.sourceMsgId || prefill?.sourceDocIds?.length);

  const roomMembers: RosterAgentLike[] = useMemo(() => {
    if (!sourceRoom) return [];
    const adminId = (sourceRoom.admin_agent_id || "").trim();
    return sourceRoom.members.filter((m) => !adminId || m.id !== adminId);
  }, [sourceRoom]);

  const initialDerived = useMemo(
    () =>
      deriveStagesFromRoster({
        roomMembers: sourceRoom?.members,
        adminAgentId: sourceRoom?.admin_agent_id,
        allAgents: agents,
        defaultWorkspaceId: initialWsId,
        defaultWorkspaceName: initialWsName,
        defaultCwd: initialCwd,
        fromChatProposal,
        suggestedRoles: prefill?.suggestedRoles,
        t,
      }),
    // Only compute initial snapshot once on mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  );

  const [title, setTitle] = useState(prefill?.title || "");
  const [brief, setBrief] = useState(prefill?.brief || "");
  const [isolation, setIsolation] = useState<IsolationMode>("sandbox");
  const [policy, setPolicy] = useState<ApprovalPolicy>(globalWorkPolicy);
  const [stages, setStages] = useState<DraftStage[]>(initialDerived.stages);
  const [skippedPlanningMembers, setSkippedPlanningMembers] = useState<RosterAgentLike[]>(
    initialDerived.skippedPlanningMembers
  );
  const [driverInfoByCwd, setDriverInfoByCwd] = useState<Record<string, DriverDetectionInfo>>({});
  const probedDirsRef = useRef<Set<string>>(new Set());
  const [submitting, setSubmitting] = useState(false);

  const { pick } = useFolderPicker();

  // Probe WorkDriver automatically whenever any Produce unit's target folder changes (deduplicated).
  useEffect(() => {
    const dirs = Array.from(
      new Set(
        stages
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
  }, [stages]);

  const wsOptions = useMemo(() => buildWorkspaceSelectOptions(workspaces), [workspaces]);

  const handleIncludePlanningStage = () => {
    if (skippedPlanningMembers.length === 0) return;
    const planningStage = createDraftStage({
      roleKey: "planning",
      stageKind: "produce",
      units: skippedPlanningMembers.map((m, idx) =>
        createDraftUnit({
          title:
            skippedPlanningMembers.length > 1
              ? m.display_name || m.name || t("work:create.defaultParallelUnitTitle", { index: idx + 1 })
              : initialWsName,
          workspaceId: initialWsId,
          targetCwd: initialCwd,
          agentId: m.id,
        })
      ),
      t,
    });
    setStages((prev) => {
      if (prev.some((s) => s.roleKey === "planning")) return prev;
      const researchIdx = prev.findIndex((s) => s.roleKey === "research");
      const insertAt = researchIdx >= 0 ? researchIdx + 1 : 0;
      const copy = [...prev];
      copy.splice(insertAt, 0, planningStage);
      return copy;
    });
  };

  const handleResetFromRoster = () => {
    const next = deriveStagesFromRoster({
      roomMembers: sourceRoom?.members,
      adminAgentId: sourceRoom?.admin_agent_id,
      allAgents: agents,
      defaultWorkspaceId: initialWsId,
      defaultWorkspaceName: initialWsName,
      defaultCwd: initialCwd,
      fromChatProposal,
      suggestedRoles: prefill?.suggestedRoles,
      t,
    });
    setStages(next.stages);
    setSkippedPlanningMembers(next.skippedPlanningMembers);
  };

  const handlePickFolder = useCallback(
    async (currentDir: string) => {
      return pick(currentDir || defaultWorkspace, t("work:create.unitDirPlaceholder"));
    },
    [pick, defaultWorkspace, t]
  );

  const handleSubmit = async () => {
    if (!title.trim()) {
      toast(t("work:create.needTitle"));
      return;
    }
    const validationError = validateDraftStages(stages, t);
    if (validationError) {
      toast(validationError);
      return;
    }

    const serializedStages = serializeDraftStages(stages, title.trim(), initialWsId);

    setSubmitting(true);
    try {
      const created = await ipc.createWorkOrder({
        title: title.trim(),
        brief: brief.trim(),
        root_workspace_id: initialWsId,
        source_room_id: prefill?.roomId || "",
        source_msg_id: prefill?.sourceMsgId ?? null,
        source_doc_ids: prefill?.sourceDocIds || [],
        isolation_mode: isolation,
        approval_policy: policy,
        max_rework_rounds: 2,
        stages: serializedStages,
      });
      toast(t("work:create.createdToast", { title: created.title }));
      selectWorkOrder(created.id);
      if (!(tab === "messages" && prefill?.roomId)) {
        openWorkOrderInHub(created.id);
      }
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSubmitting(false);
    }
  };

  const hasFileEditingStage = stages.some(
    (st) => st.stageKind === "produce" && st.executionMode === "edit_files"
  );
  const startsImmediately =
    policy === "full_auto" ||
    policy === "sandbox_auto" ||
    (policy === "gate_start_and_deliver" && !hasFileEditingStage);

  const titleIme = useImeInput(() => {
    void handleSubmit();
  });

  return (
    <Modal
      title={t("work:create.modalTitle")}
      size="wide"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" disabled={submitting} onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={submitting}
            onClick={() => void handleSubmit()}
          >
            {startsImmediately
              ? t("work:create.submitCreateAndRun")
              : t("work:create.submitCreate")}
          </button>
        </>
      }
    >
      <div className="wk-create-form">
        <div className="field">
          <label className="field-label-text">{t("work:create.titleLabel")}</label>
          <input
            type="text"
            value={title}
            autoFocus
            placeholder={t("work:create.titlePlaceholder")}
            onChange={(e) => setTitle(e.target.value)}
            onCompositionStart={titleIme.onCompositionStart}
            onCompositionEnd={titleIme.onCompositionEnd}
            onKeyDown={titleIme.onKeyDown}
          />
        </div>

        <div className="field">
          <label className="field-label-text">{t("work:create.briefLabel")}</label>
          <textarea
            rows={4}
            value={brief}
            placeholder={t("work:create.briefPlaceholder")}
            onChange={(e) => setBrief(e.target.value)}
          />
        </div>

        <div className={hasFileEditingStage ? "wk-create-grid-2" : "wk-create-grid-1"}>
          {hasFileEditingStage && (
            <div className="field">
              <label className="field-label-text">{t("work:create.isolationLabel")}</label>
              <div className="wk-seg-group">
                <button
                  type="button"
                  className={`wk-seg-btn ${isolation === "sandbox" ? "active" : ""}`}
                  onClick={() => setIsolation("sandbox")}
                >
                  {t("work:isolation.sandbox")}
                </button>
                <button
                  type="button"
                  className={`wk-seg-btn ${isolation === "in_place" ? "active" : ""}`}
                  onClick={() => {
                    setIsolation("in_place");
                    if (policy === "sandbox_auto") setPolicy("supervised");
                  }}
                >
                  {t("work:isolation.in_place")}
                </button>
              </div>
              <div className="field-hint-note">{t(`work:isolation.${isolation}Hint`)}</div>
            </div>
          )}

          <div className="field">
            <label className="field-label-text">{t("work:create.policyLabel")}</label>
            <Select
              value={policy}
              onChange={(v) => setPolicy(v as ApprovalPolicy)}
              options={[
                { value: "supervised", label: t("work:policy.supervised") },
                { value: "per_stage", label: t("work:policy.per_stage") },
                {
                  value: "gate_start_and_deliver",
                  label: t("work:policy.gate_start_and_deliver"),
                },
                { value: "sandbox_auto", label: t("work:policy.sandbox_auto") },
                { value: "full_auto", label: t("work:policy.full_auto") },
              ]}
            />
            <div className="field-hint-note">{t(`work:policy.${policy}_desc`)}</div>
          </div>
        </div>

        <StagePipelineEditor
          stages={stages}
          onChange={setStages}
          roomMembers={roomMembers}
          allAgents={agents}
          wsOptions={wsOptions}
          defaultWorkspaceId={initialWsId}
          defaultWorkspaceName={initialWsName}
          defaultCwd={initialCwd}
          resolveWsCwd={resolveWsCwd}
          driverInfoByCwd={driverInfoByCwd}
          onPickFolder={handlePickFolder}
          skippedPlanningMembers={skippedPlanningMembers}
          onIncludePlanningStage={handleIncludePlanningStage}
          canResetFromRoster={initialDerived.usedRoomRoster}
          onResetFromRoster={handleResetFromRoster}
        />
      </div>
    </Modal>
  );
};
