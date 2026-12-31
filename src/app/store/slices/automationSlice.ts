import i18n from "@/i18n";
import type { AppSliceCreator, AutomationSlice } from "@/app/store/types";
import {
  appendLaneToParallel,
  appendRouteToCondition,
  applyNaturalWorkflowPrompt,
  areWorkflowContentsEqual,
  canDeleteWorkflowStep,
  convertForkStepKind,
  createDefaultStep,
  flattenStepRefs,
  formatScheduleTimeLabel,
  generateWorkflowFromPrompt,
  insertStepAtTarget,
  makeId,
  removeStepById,
  reorderTrunkSteps,
  resolveWorkflowHarnessLabel,
  splitSequenceIntoBranch,
  updateStepById,
  validatePartialSelection,
} from "@/features/automation/automationHelpers";
import {
  buildExplicitDemoSeed,
  loadSpaceAutomationState,
  saveSpaceAutomationState,
} from "@/features/automation/automationStorage";
import { ipc } from "@/shared/api/ipcClient";
import type {
  PartialRunSelection,
  ScheduleRule,
  WorkflowDefinition,
  WorkflowRun,
  WorkflowStep,
  WorkflowStepKind,
} from "@/shared/types/domain";
import { DEFAULT_SPACE_ID } from "@/shared/types/domain";

const initialSpaceState = loadSpaceAutomationState(DEFAULT_SPACE_ID);

export const createAutomationSlice: AppSliceCreator<AutomationSlice> = (set, get) => {
  const persistCurrent = () => {
    const s = get();
    saveSpaceAutomationState(s.activeSpaceId || DEFAULT_SPACE_ID, {
      workflows: s.workflows,
      runs: s.workflowRuns,
      schedules: s.scheduleRules,
      aiDrafts: s.aiWorkflowDrafts,
      nextRunSeq: s.automationRunSeq,
    });
  };

  const syncWorkflowToBackend = (workflowId: string, expectedVersion?: number) => {
    const wf = get().workflows.find((item) => item.id === workflowId);
    if (!wf) return;
    void ipc.saveWorkflow(wf, expectedVersion ?? null).catch((err) => {
      const msg = err instanceof Error ? err.message : String(err || "");
      if (msg.includes("version_conflict")) {
        get().toast(i18n.t("automation:toasts.versionConflict"));
        const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
        void ipc
          .listWorkflows(spaceId)
          .then((fresh) => {
            set({ workflows: fresh });
            persistCurrent();
          })
          .catch(() => undefined);
      }
    });
  };

  const mergeBackendRun = (run: WorkflowRun, optimisticRunId?: string) => {
    set((s) => {
      const filtered = s.workflowRuns.filter(
        (r) => r.id !== run.id && (!optimisticRunId || r.id !== optimisticRunId)
      );
      const nextRuns = [run, ...filtered];
      const nextActiveId =
        optimisticRunId && s.activeWorkflowRunId === optimisticRunId
          ? run.id
          : s.activeWorkflowRunId;
      return {
        workflowRuns: nextRuns,
        activeWorkflowRunId: nextActiveId,
        automationRunSeq: Math.max(s.automationRunSeq, run.runNumber + 1),
      };
    });
    persistCurrent();
  };

  return {
    automationSubView: "workflows",
    activeWorkflowId: null,
    activeWorkflowRunId: null,
    workflowEditorMode: "edit",
    automationSearchQuery: "",
    scheduleDrawerOpen: false,
    editingScheduleId: null,
    workflows: initialSpaceState.workflows,
    workflowRuns: initialSpaceState.runs,
    scheduleRules: initialSpaceState.schedules,
    aiWorkflowDrafts: initialSpaceState.aiDrafts,
    automationRunSeq: initialSpaceState.nextRunSeq,

    syncAutomationForSpace: (spaceId) => {
      const targetSpace = spaceId || DEFAULT_SPACE_ID;
      const loaded = loadSpaceAutomationState(targetSpace);
      set({
        workflows: loaded.workflows,
        workflowRuns: loaded.runs,
        scheduleRules: loaded.schedules,
        aiWorkflowDrafts: loaded.aiDrafts,
        automationRunSeq: loaded.nextRunSeq,
        activeWorkflowId: null,
        activeWorkflowRunId: null,
        workflowEditorMode: "edit",
        scheduleDrawerOpen: false,
        editingScheduleId: null,
      });

      void Promise.all([
        ipc.listWorkflows(targetSpace),
        ipc.listWorkflowRuns(targetSpace),
        ipc.listSchedules(targetSpace),
        ipc.listWorkflowDrafts(targetSpace, "pending").catch(() => []),
      ])
        .then(([remoteWorkflows, remoteRuns, remoteSchedules, remoteDrafts]) => {
          if ((get().activeSpaceId || DEFAULT_SPACE_ID) !== targetSpace) return;
          set({
            workflows: remoteWorkflows,
            workflowRuns: remoteRuns,
            scheduleRules: remoteSchedules,
            aiWorkflowDrafts: remoteDrafts.length > 0 ? remoteDrafts : get().aiWorkflowDrafts,
            automationRunSeq:
              remoteRuns.reduce((m, r) => Math.max(m, r.runNumber), 0) + 1,
          });
          persistCurrent();
        })
        .catch(() => {
          // Graceful fallback to localStorage cache in standalone web preview
        });
    },

    setAutomationSubView: (subView) =>
      set({
        tab: "automation",
        automationSubView: subView,
        activeWorkflowId: null,
        activeWorkflowRunId: null,
        workflowEditorMode: "edit",
        scheduleDrawerOpen: false,
        editingScheduleId: null,
      }),

    setAutomationSearchQuery: (query) => set({ automationSearchQuery: query }),

    openWorkflowEditor: (workflowId, mode = "edit") =>
      set({
        tab: "automation",
        automationSubView: "workflows",
        activeWorkflowId: workflowId,
        activeWorkflowRunId: null,
        workflowEditorMode: mode,
        scheduleDrawerOpen: false,
      }),

    closeWorkflowEditor: () =>
      set({
        activeWorkflowId: null,
        workflowEditorMode: "edit",
      }),

    setWorkflowEditorMode: (mode) => set({ workflowEditorMode: mode }),

    openWorkflowRun: (runId) =>
      set({
        tab: "automation",
        activeWorkflowRunId: runId,
        activeWorkflowId: null,
        workflowEditorMode: "edit",
        scheduleDrawerOpen: false,
      }),

    closeWorkflowRun: () => set({ activeWorkflowRunId: null }),

    openScheduleDrawer: (scheduleId = null) =>
      set({
        tab: "automation",
        automationSubView: "schedules",
        activeWorkflowId: null,
        activeWorkflowRunId: null,
        scheduleDrawerOpen: true,
        editingScheduleId: scheduleId,
      }),

    closeScheduleDrawer: () =>
      set({
        scheduleDrawerOpen: false,
        editingScheduleId: null,
      }),

    createWorkflowFromInput: ({ mode, name, description, prompt }) => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const wf: WorkflowDefinition =
        mode === "chat"
          ? generateWorkflowFromPrompt(spaceId, prompt || description || "", name)
          : {
              id: makeId("wf"),
              spaceId,
              name: name?.trim() || "未命名工作流",
              description: description?.trim() || "按步骤顺序推进，AI 自动衔接上下游数据。",
              icon: "flow",
              tag: "草稿",
              lifecycle: "draft",
              version: 1,
              scheduleEnabled: false,
              chatCallable: true,
              harnessPolicy: "follow_global",
              steps: [createDefaultStep("tool"), createDefaultStep("dynamic_agent")],
              lastRunSummary: "尚未运行",
              lastRunTone: "muted",
              updatedAt: Date.now(),
            };

      set((s) => ({
        workflows: [wf, ...s.workflows],
        tab: "automation",
        automationSubView: "workflows",
        activeWorkflowId: wf.id,
        activeWorkflowRunId: null,
        workflowEditorMode: "edit",
      }));
      persistCurrent();
      void ipc.saveWorkflow(wf).catch(() => undefined);
      get().toast(i18n.t("automation:toasts.workflowCreated", { name: wf.name }));
      return wf;
    },

    updateWorkflow: (workflowId, updater) => {
      let prevVersion: number | undefined;
      let changed = false;
      set((s) => ({
        workflows: s.workflows.map((wf) => {
          if (wf.id !== workflowId) return wf;
          const next = updater(wf);
          if (areWorkflowContentsEqual(wf, next)) {
            return next;
          }
          changed = true;
          prevVersion = wf.version;
          return {
            ...next,
            version: next.version > wf.version ? next.version : wf.version + 1,
            updatedAt: Date.now(),
          };
        }),
      }));
      persistCurrent();
      if (changed) {
        syncWorkflowToBackend(workflowId, prevVersion);
      }
    },

    publishWorkflow: (workflowId) => {
      let publishedName = "";
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      set((s) => ({
        workflows: s.workflows.map((wf) => {
          if (wf.id !== workflowId) return wf;
          publishedName = wf.name;
          return {
            ...wf,
            lifecycle: "ready",
            tag: wf.tag === "草稿" || wf.tag === "Draft" ? "手动 / 对话" : wf.tag,
            version: wf.version + 1,
            updatedAt: Date.now(),
          };
        }),
      }));
      persistCurrent();
      const targetWf = get().workflows.find((w) => w.id === workflowId);
      if (targetWf) {
        void ipc
          .saveWorkflow(targetWf)
          .then(() => ipc.publishWorkflow(workflowId, spaceId))
          .catch(() => undefined);
      }
      if (publishedName) {
        get().toast(i18n.t("automation:toasts.workflowPublished", { name: publishedName }));
      }
    },

    deleteWorkflow: (workflowId) => {
      let deletedName = "";
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      set((s) => {
        const target = s.workflows.find((wf) => wf.id === workflowId);
        if (target) deletedName = target.name;
        return {
          workflows: s.workflows.filter((wf) => wf.id !== workflowId),
          activeWorkflowId: s.activeWorkflowId === workflowId ? null : s.activeWorkflowId,
        };
      });
      persistCurrent();
      void ipc.deleteWorkflow(workflowId, spaceId).catch(() => undefined);
      if (deletedName) {
        get().toast(i18n.t("automation:toasts.workflowDeleted", { name: deletedName }));
      }
    },

    updateWorkflowStep: (workflowId, stepId, updater) => {
      let prevVersion: number | undefined;
      let changed = false;
      set((s) => ({
        workflows: s.workflows.map((wf) => {
          if (wf.id !== workflowId) return wf;
          const nextSteps = updateStepById(wf.steps, stepId, updater);
          const candidate = { ...wf, steps: nextSteps };
          if (areWorkflowContentsEqual(wf, candidate)) {
            return wf;
          }
          changed = true;
          prevVersion = wf.version;
          return {
            ...candidate,
            version: wf.version + 1,
            updatedAt: Date.now(),
          };
        }),
      }));
      persistCurrent();
      if (changed) {
        syncWorkflowToBackend(workflowId, prevVersion);
      }
    },

    insertWorkflowStep: (workflowId, target, kind: WorkflowStepKind) => {
      const newStep = createDefaultStep(kind);
      set((s) => ({
        workflows: s.workflows.map((wf) =>
          wf.id === workflowId
            ? {
                ...wf,
                version: wf.version + 1,
                steps: insertStepAtTarget(wf.steps, target, newStep),
                updatedAt: Date.now(),
              }
            : wf
        ),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId);
      return newStep.id;
    },

    splitWorkflowTrunkBranch: (
      workflowId,
      target,
      kind: WorkflowStepKind,
      forkKind: "parallel" | "condition" = "parallel"
    ) => {
      const normalizedTarget =
        typeof target === "number" ? { scope: "trunk" as const, afterIndex: target } : target;
      const newStep = createDefaultStep(kind);
      let createdId = newStep.id;
      set((s) => ({
        workflows: s.workflows.map((wf) => {
          if (wf.id !== workflowId) return wf;
          const res = splitSequenceIntoBranch(wf.steps, normalizedTarget, newStep, forkKind, {
            conditionTitle: i18n.t("automation:editor.wire.newBranchTitle"),
            conditionSubtitle: i18n.t("automation:editor.wire.newBranchSub"),
            existingRouteLabel: i18n.t("automation:editor.wire.existingRouteLabel"),
            newRouteLabel: i18n.t("automation:editor.wire.newRouteLabel"),
            parallelTitle: i18n.t("automation:editor.wire.newParallelTitle"),
            parallelSubtitle: i18n.t("automation:editor.wire.newParallelSub"),
            parallelLaneA: i18n.t("automation:editor.wire.parallelLaneA"),
            parallelLaneB: i18n.t("automation:editor.wire.parallelLaneB"),
          });
          createdId = res.createdStepId;
          return {
            ...wf,
            version: wf.version + 1,
            steps: res.steps,
            updatedAt: Date.now(),
          };
        }),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId);
      return createdId;
    },

    appendWorkflowConditionRoute: (workflowId, conditionStepId, kind: WorkflowStepKind) => {
      const newStep = createDefaultStep(kind);
      set((s) => ({
        workflows: s.workflows.map((wf) =>
          wf.id === workflowId
            ? {
                ...wf,
                version: wf.version + 1,
                steps: appendRouteToCondition(
                  wf.steps,
                  conditionStepId,
                  newStep,
                  i18n.t("automation:editor.wire.newRouteLabel")
                ),
                updatedAt: Date.now(),
              }
            : wf
        ),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId);
      return newStep.id;
    },

    appendWorkflowParallelLane: (workflowId, parallelStepId, kind: WorkflowStepKind) => {
      const newStep = createDefaultStep(kind);
      set((s) => ({
        workflows: s.workflows.map((wf) =>
          wf.id === workflowId
            ? {
                ...wf,
                version: wf.version + 1,
                steps: appendLaneToParallel(
                  wf.steps,
                  parallelStepId,
                  newStep,
                  i18n.t("automation:editor.wire.parallelLanePrefix")
                ),
                updatedAt: Date.now(),
              }
            : wf
        ),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId);
      return newStep.id;
    },

    convertWorkflowForkKind: (workflowId, stepId, targetKind) => {
      set((s) => ({
        workflows: s.workflows.map((wf) =>
          wf.id === workflowId
            ? {
                ...wf,
                version: wf.version + 1,
                steps: convertForkStepKind(wf.steps, stepId, targetKind),
                updatedAt: Date.now(),
              }
            : wf
        ),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId);
    },

    removeWorkflowStep: (workflowId, stepId) => {
      const targetWf = get().workflows.find((w) => w.id === workflowId);
      if (!targetWf || !canDeleteWorkflowStep(targetWf.steps, stepId)) {
        return;
      }
      const prevVersion = targetWf.version;
      set((s) => ({
        workflows: s.workflows.map((wf) =>
          wf.id === workflowId
            ? {
                ...wf,
                version: wf.version + 1,
                steps: removeStepById(wf.steps, stepId),
                updatedAt: Date.now(),
              }
            : wf
        ),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId, prevVersion);
    },

    reorderWorkflowTrunk: (workflowId, fromIndex, toIndex) => {
      if (fromIndex === toIndex) return;
      const targetWf = get().workflows.find((w) => w.id === workflowId);
      const prevVersion = targetWf?.version;
      set((s) => ({
        workflows: s.workflows.map((wf) =>
          wf.id === workflowId
            ? {
                ...wf,
                version: wf.version + 1,
                steps: reorderTrunkSteps(wf.steps, fromIndex, toIndex),
                updatedAt: Date.now(),
              }
            : wf
        ),
      }));
      persistCurrent();
      syncWorkflowToBackend(workflowId, prevVersion);
    },

    applyNaturalEditToWorkflow: async (workflowId, prompt) => {
      const cleanPrompt = prompt.trim();
      if (!cleanPrompt) return null;
      const wf = get().workflows.find((item) => item.id === workflowId);
      if (!wf) return null;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;

      try {
        // Ensure latest workflow exists in SQLite before asking backend patch engine
        await ipc.saveWorkflow({ ...wf, spaceId });
        const result = await ipc.applyWorkflowNlPatch({
          spaceId,
          workflowId,
          prompt: cleanPrompt,
          expectedDefinitionVersion: wf.version,
          previewOnly: false,
        });
        set((s) => ({
          workflows: s.workflows.map((item) =>
            item.id === workflowId ? result.workflow : item
          ),
        }));
        persistCurrent();
        get().toast(result.patch.summary || i18n.t("automation:toasts.aiAdjusted"));
        return result.selectedStepId ?? null;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err || "");
        // Real backend validation/conflict errors MUST NOT silently mutate local state!
        if (
          msg.includes("workflow.") ||
          msg.includes("version_conflict") ||
          msg.includes("patch_")
        ) {
          get().toast(msg);
          return null;
        }
        // Fallback only when IPC is unreachable (standalone browser preview)
        let nextSelected: string | null = null;
        set((s) => ({
          workflows: s.workflows.map((item) => {
            if (item.id !== workflowId) return item;
            const res = applyNaturalWorkflowPrompt(item, cleanPrompt);
            nextSelected = res.selectedStepId;
            return res.workflow;
          }),
        }));
        persistCurrent();
        get().toast(i18n.t("automation:toasts.aiAdjusted"));
        return nextSelected;
      }
    },

    importExampleWorkflows: () => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const seed = buildExplicitDemoSeed(spaceId);
      const existingIds = new Set(get().workflows.map((w) => w.id));
      const freshWorkflows = seed.workflows.filter((w) => !existingIds.has(w.id));
      if (freshWorkflows.length === 0) {
        get().toast(i18n.t("automation:toasts.examplesAlreadyImported"));
        return;
      }
      set((s) => ({
        workflows: [...freshWorkflows, ...s.workflows],
        aiWorkflowDrafts:
          s.aiWorkflowDrafts.length > 0 ? s.aiWorkflowDrafts : seed.aiDrafts,
      }));
      persistCurrent();
      for (const wf of freshWorkflows) {
        void ipc.saveWorkflow({ ...wf, spaceId }).catch(() => undefined);
      }
      get().toast(
        i18n.t("automation:toasts.examplesImported", { count: freshWorkflows.length })
      );
    },

    refreshWorkflowRun: async (runId) => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      try {
        const fetched = await ipc.getWorkflowRun(runId, spaceId);
        if (fetched) {
          mergeBackendRun(fetched);
        }
      } catch {
        // Ignore in offline preview
      }
    },

    adoptAiWorkflowDraft: (draftId) => {
      const draft = get().aiWorkflowDrafts.find((d) => d.id === draftId);
      if (!draft) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const wf: WorkflowDefinition = {
        id: makeId("wf"),
        spaceId,
        name: draft.name,
        description: draft.description,
        icon: "spark",
        tag: "AI 提炼",
        lifecycle: "ready",
        version: 1,
        scheduleEnabled: false,
        chatCallable: true,
        harnessPolicy: "follow_global",
        steps: draft.steps,
        lastRunSummary: "尚未运行",
        lastRunTone: "muted",
        updatedAt: Date.now(),
      };
      set((s) => ({
        workflows: [wf, ...s.workflows],
        aiWorkflowDrafts: s.aiWorkflowDrafts.filter((d) => d.id !== draftId),
        activeWorkflowId: wf.id,
        activeWorkflowRunId: null,
        workflowEditorMode: "edit",
      }));
      persistCurrent();
      void ipc
        .adoptWorkflowDraft({
          spaceId,
          draftId,
          adoptionRequestId: `adopt:${draftId}`,
        })
        .then((res) => {
          set((s) => ({
            workflows: [
              res.workflow,
              ...s.workflows.filter((w) => w.id !== wf.id && w.id !== res.workflow.id),
            ],
            activeWorkflowId: res.workflow.id,
          }));
          persistCurrent();
        })
        .catch(() => {
          void ipc.saveWorkflow(wf).catch(() => undefined);
        });
      get().toast(i18n.t("automation:toasts.draftAdopted", { name: wf.name }));
    },

    dismissAiWorkflowDraft: (draftId) => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      set((s) => ({
        aiWorkflowDrafts: s.aiWorkflowDrafts.filter((d) => d.id !== draftId),
      }));
      persistCurrent();
      void ipc.dismissWorkflowDraft(draftId, spaceId).catch(() => undefined);
      get().toast(i18n.t("automation:toasts.draftDismissed"));
    },

    startWorkflowRun: (workflowId, partial?: PartialRunSelection) => {
      const wf = get().workflows.find((w) => w.id === workflowId);
      if (!wf) return null;

      // Audit #1 & Canvas #2: validate partial selection BEFORE creating any run!
      let partialRangeLabel: string | undefined;
      const flat = flattenStepRefs(wf.steps);
      let slice = flat;
      if (partial) {
        const validation = validatePartialSelection(wf.steps, partial);
        if (!validation.valid) {
          get().toast(
            validation.errorMessage || i18n.t("automation:editor.partial.invalidScopeFallback")
          );
          return null;
        }
        slice = flat.filter((r) => validation.inScopeIds.has(r.step.id));
        if (validation.startRef && validation.endRef) {
          partialRangeLabel = `${validation.startRef.displayCode} → ${validation.endRef.displayCode}`;
        }
      }

      const runNumber = get().automationRunSeq;
      const harnessLabel = resolveWorkflowHarnessLabel(wf, get().settings, get().providers);
      const confirmIdx = slice.findIndex((r) => r.step.kind === "human_confirm");
      const hasConfirm = confirmIdx >= 0;
      const confirmStep: WorkflowStep | null = hasConfirm ? slice[confirmIdx].step : null;

      const stepsProgress = slice.map((ref, idx) => {
        if (hasConfirm && idx > confirmIdx) {
          return {
            stepId: ref.step.id,
            title: ref.step.title,
            status: "pending" as const,
            nodeKind: ref.step.kind,
          };
        }
        if (hasConfirm && idx === confirmIdx) {
          return {
            stepId: ref.step.id,
            title: ref.step.title,
            status: "awaiting_confirm" as const,
            meta: "等待中",
            nodeKind: ref.step.kind,
          };
        }
        if (ref.step.kind === "condition") {
          const firstRoute = ref.step.routes?.[0]?.label || "命中分支";
          return {
            stepId: ref.step.id,
            title: ref.step.title,
            status: "branch_matched" as const,
            meta: firstRoute.slice(0, 4),
            nodeKind: ref.step.kind,
            selectedRouteLabel: firstRoute,
          };
        }
        return {
          stepId: ref.step.id,
          title: ref.step.title,
          status: "done" as const,
          meta: ref.step.kind === "dynamic_agent" ? "12s" : "0.4s",
          nodeKind: ref.step.kind,
        };
      });

      const run: WorkflowRun = {
        id: makeId("run"),
        runNumber,
        spaceId: get().activeSpaceId || DEFAULT_SPACE_ID,
        workflowId: wf.id,
        workflowName: wf.name,
        status: hasConfirm ? "awaiting_confirm" : "running",
        definitionVersion: wf.version,
        triggerLabel: partial ? "局部范围试跑" : "手动运行",
        harnessLabel,
        isPartialTest: Boolean(partial),
        partialRangeLabel,
        startedAt: Date.now(),
        updatedAt: Date.now(),
        skippedBranchNote: slice.some((r) => r.step.kind === "condition")
          ? "未命中已跳过：默认分支"
          : undefined,
        steps: stepsProgress,
        confirmPayload:
          hasConfirm && confirmStep
            ? {
                eyebrow: partial
                  ? `局部试跑 · ${confirmStep.title}`
                  : `步骤 ${slice[confirmIdx].displayCode} · ${confirmStep.title}`,
                sourceNote: partial?.replacementFileName
                  ? `基于替代材料「${partial.replacementFileName}」生成 · 不触发终点后写入`
                  : `基于当前工作流上游产出生成 · 由 One 本地持久化现场`,
                draftTitle: `${wf.name} · 运行 #${runNumber} 草稿`,
                draftBody:
                  "一、本次执行摘要\n已完成上游信息整理与校验，所有产物与检查点保存在 One 本机。\n\n二、待你确认事项\n请直接点击修改正文内容，并在下方勾选本次需要放行的后续操作。",
                actions: (confirmStep.confirmActions || []).map((a) => ({
                  id: a.id,
                  label: a.label,
                  hint: a.hint,
                  checked: partial ? false : a.defaultChecked,
                  external: a.external,
                })),
              }
            : undefined,
      };

      set((s) => ({
        workflowRuns: [run, ...s.workflowRuns],
        automationRunSeq: s.automationRunSeq + 1,
        workflows: s.workflows.map((w) =>
          w.id === wf.id && !partial
            ? {
                ...w,
                lifecycle: "ready",
                tag: w.tag === "草稿" || w.tag === "Draft" ? "手动 / 对话" : w.tag,
                lastRunSummary: hasConfirm
                  ? `运行 #${runNumber} 待你确认`
                  : `运行 #${runNumber} 执行中`,
                lastRunTone: hasConfirm ? "warn" : "ok",
              }
            : w
        ),
        activeWorkflowRunId: run.id,
        activeWorkflowId: null,
        workflowEditorMode: "edit",
      }));
      persistCurrent();
      const targetSpace = get().activeSpaceId || DEFAULT_SPACE_ID;
      void ipc
        .saveWorkflow({ ...wf, spaceId: targetSpace })
        .then(() =>
          ipc.startWorkflowRun({
            spaceId: targetSpace,
            workflowId: wf.id,
            triggerLabel: partial ? "局部范围试跑" : "手动运行",
            partial: partial || null,
          })
        )
        .then((backendRun) => {
          mergeBackendRun(backendRun, run.id);
        })
        .catch((err) => {
          const msg = err instanceof Error ? err.message : String(err || "");
          if (msg.includes("workflow.")) {
            set((s) => ({
              workflowRuns: s.workflowRuns.filter((r) => r.id !== run.id),
              activeWorkflowRunId:
                s.activeWorkflowRunId === run.id ? null : s.activeWorkflowRunId,
            }));
            persistCurrent();
            get().toast(msg);
          }
        });

      get().toast(
        partial
          ? i18n.t("automation:toasts.partialRunStarted", { num: runNumber })
          : i18n.t("automation:toasts.runStarted", { num: runNumber })
      );
      return run.id;
    },

    resumeInterruptedRun: (runId) => {
      const target = get().workflowRuns.find((r) => r.id === runId);
      if (!target) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      // Audit #3: NEVER infer step types or state transitions from step titles!
      set((s) => ({
        workflowRuns: s.workflowRuns.map((r) => {
          if (r.id !== runId) return r;
          return {
            ...r,
            status: "running",
            updatedAt: Date.now(),
            interruptedAtStepTitle: undefined,
            interruptedSummary: undefined,
            steps: r.steps.map((st) =>
              st.status === "interrupted"
                ? { ...st, status: "running" as const, meta: "恢复中" }
                : st
            ),
          };
        }),
        activeWorkflowRunId: runId,
        activeWorkflowId: null,
      }));
      persistCurrent();
      void ipc
        .resumeWorkflowRun(runId, spaceId)
        .then((backendRun) => mergeBackendRun(backendRun))
        .catch(() => undefined);
      get().toast(i18n.t("automation:toasts.runResumed", { num: target.runNumber }));
    },

    discardInterruptedRun: (runId) => {
      const target = get().workflowRuns.find((r) => r.id === runId);
      if (!target) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      // Audit #4: Preserve cancelled run history & artifacts (NEVER delete the run record!)
      set((s) => ({
        workflowRuns: s.workflowRuns.map((r) =>
          r.id === runId
            ? {
                ...r,
                status: "cancelled",
                updatedAt: Date.now(),
                interruptedSummary: undefined,
              }
            : r
        ),
        activeWorkflowRunId: s.activeWorkflowRunId === runId ? null : s.activeWorkflowRunId,
      }));
      persistCurrent();
      void ipc
        .discardWorkflowRun(runId, spaceId)
        .then(() => ipc.getWorkflowRun(runId, spaceId))
        .then((fresh) => {
          if (fresh) mergeBackendRun(fresh);
        })
        .catch(() => undefined);
      get().toast(i18n.t("automation:toasts.runDiscarded", { num: target.runNumber }));
    },

    submitRunConfirmation: (runId, payload) => {
      const target = get().workflowRuns.find((r) => r.id === runId);
      if (!target) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const selectedCount = payload.actions.filter((a) => a.checked).length;
      const openApprovalWaits = (target.waits || []).filter((w) => Boolean(w.confirmPayload));
      const hasOtherOpenWaits =
        payload.waitId &&
        openApprovalWaits.some((w) => w.waitId !== payload.waitId);

      set((s) => ({
        workflowRuns: s.workflowRuns.map((r) => {
          if (r.id !== runId) return r;
          const remainingWaits = payload.waitId
            ? (r.waits || []).filter((w) => w.waitId !== payload.waitId)
            : [];
          return {
            ...r,
            status: hasOtherOpenWaits ? "awaiting_confirm" : "running",
            updatedAt: Date.now(),
            waits: remainingWaits,
            confirmPayload: hasOtherOpenWaits
              ? remainingWaits.find((w) => w.confirmPayload)?.confirmPayload
              : r.confirmPayload
                ? {
                    ...r.confirmPayload,
                    draftTitle: payload.draftTitle,
                    draftBody: payload.draftBody,
                    actions: payload.actions,
                  }
                : undefined,
          };
        }),
      }));
      persistCurrent();
      void ipc
        .submitWorkflowConfirm(
          runId,
          {
            waitId: payload.waitId,
            materialSetId: payload.materialSetId,
            expectedRevision: payload.expectedRevision ?? target.revision,
            decision: payload.decision ?? "approve",
            reworkTargetNodeIds: payload.reworkTargetNodeIds,
            draftTitle: payload.draftTitle,
            draftBody: payload.draftBody,
            actions: payload.actions,
          },
          spaceId
        )
        .then((backendRun) => {
          mergeBackendRun(backendRun);
          if (backendRun.status === "completed" && !target.isPartialTest) {
            set((s) => ({
              workflows: s.workflows.map((w) =>
                w.id === target.workflowId
                  ? { ...w, lastRunSummary: "刚刚 已完成", lastRunTone: "ok" }
                  : w
              ),
            }));
            persistCurrent();
          }
        })
        .catch((err) => {
          const msg = err instanceof Error ? err.message : String(err || "");
          if (msg) get().toast(msg);
          void get().refreshWorkflowRun(runId);
        });
      get().toast(i18n.t("automation:toasts.confirmSubmitted", { count: selectedCount }));
    },

    returnRunForRevision: (runId, opts) => {
      const target = get().workflowRuns.find((r) => r.id === runId);
      if (!target) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const openWait =
        (opts?.waitId
          ? (target.waits || []).find((w) => w.waitId === opts.waitId)
          : (target.waits || []).find((w) => Boolean(w.confirmPayload))) || null;

      void ipc
        .submitWorkflowConfirm(
          runId,
          {
            waitId: opts?.waitId ?? openWait?.waitId,
            materialSetId: opts?.materialSetId ?? openWait?.materialSetId,
            expectedRevision: opts?.expectedRevision ?? target.revision,
            decision: "rework",
            reworkTargetNodeIds: opts?.reworkTargetNodeIds,
            draftTitle: openWait?.confirmPayload?.draftTitle || target.confirmPayload?.draftTitle || "退回重写",
            draftBody: opts?.feedback || "请重新整理草稿内容",
            actions: [],
          },
          spaceId
        )
        .then((backendRun) => mergeBackendRun(backendRun))
        .catch(() => {
          set((s) => ({
            workflowRuns: s.workflowRuns.map((r) =>
              r.id !== runId || !r.confirmPayload
                ? r
                : {
                    ...r,
                    updatedAt: Date.now(),
                    confirmPayload: {
                      ...r.confirmPayload,
                      sourceNote: "已按你的要求重新整理草稿（v2）· 点击文字可直接微调",
                    },
                  }
            ),
          }));
          persistCurrent();
        });
      get().toast(i18n.t("automation:toasts.returnedForRevision"));
    },

    cancelWorkflowRun: (runId) => {
      const target = get().workflowRuns.find((r) => r.id === runId);
      if (!target) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      set((s) => ({
        workflowRuns: s.workflowRuns.map((r) =>
          r.id === runId ? { ...r, status: "cancelled", updatedAt: Date.now() } : r
        ),
      }));
      persistCurrent();
      void ipc
        .cancelWorkflowRun(runId, spaceId)
        .then((backendRun) => mergeBackendRun(backendRun))
        .catch(() => undefined);
      get().toast(i18n.t("automation:toasts.runCancelled", { num: target.runNumber }));
    },

    saveScheduleRule: (input) => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const wf = input.workflowId
        ? get().workflows.find((w) => w.id === input.workflowId)
        : undefined;
      const existing = input.id
        ? get().scheduleRules.find((r) => r.id === input.id)
        : undefined;

      // Audit #6 & 04#schedule: preserve `existing.enabled` & `existing.lastRunStatus`
      // (NEVER silently re-enable or wipe `missed_sleep`)
      const canonicalKind =
        input.actionKind === "chief_instruction" ? "agent_instruction" : input.actionKind;
      const rule: ScheduleRule = {
        id: existing?.id || makeId("sched"),
        spaceId,
        enabled: existing ? existing.enabled : true,
        cycle: input.cycle,
        weekdays: input.weekdays.length ? input.weekdays : [5],
        dayOfMonth: input.dayOfMonth || 1,
        time: input.time || "17:00",
        timezone: input.timezone || existing?.timezone || "local",
        actionKind: canonicalKind,
        workflowId: canonicalKind === "workflow" ? wf?.id || input.workflowId : undefined,
        workflowName:
          canonicalKind === "workflow" ? wf?.name || input.workflowName || "未选工作流" : undefined,
        agentId: canonicalKind === "agent_instruction" ? input.agentId : undefined,
        agentName: canonicalKind === "agent_instruction" ? input.agentName : undefined,
        needsTargetRebind: false,
        instructionText:
          canonicalKind === "agent_instruction" ? input.instructionText?.trim() : undefined,
        taskTitle: canonicalKind === "create_task" ? input.taskTitle?.trim() : undefined,
        taskProjectId: canonicalKind === "create_task" ? input.taskProjectId : undefined,
        taskProjectName:
          canonicalKind === "create_task"
            ? input.taskProjectName?.trim() || "默认项目"
            : undefined,
        taskAssigneeId: canonicalKind === "create_task" ? input.taskAssigneeId : undefined,
        initialInputTemplate: input.initialInputTemplate,
        deliveryNote: input.deliveryNote || "回传原对话与通知中心",
        missPolicy: input.missPolicy,
        lastRunStatus: existing ? existing.lastRunStatus : "never",
        lastRunLabel:
          existing?.lastRunStatus === "missed_sleep"
            ? existing.lastRunLabel
            : existing && !existing.enabled
              ? `已暂停 · 下次：${formatScheduleTimeLabel(input)}`
              : `下次：${formatScheduleTimeLabel(input)}`,
        missedCount: existing?.missedCount,
        createdBy: existing?.createdBy || "manual",
        updatedAt: Date.now(),
      };

      set((s) => ({
        scheduleRules: existing
          ? s.scheduleRules.map((r) => (r.id === existing.id ? rule : r))
          : [rule, ...s.scheduleRules],
        scheduleDrawerOpen: false,
        editingScheduleId: null,
      }));
      persistCurrent();
      void ipc
        .saveSchedule({
          id: existing?.id || rule.id,
          spaceId,
          enabled: existing ? null : rule.enabled,
          cycle: rule.cycle,
          weekdays: rule.weekdays,
          dayOfMonth: rule.dayOfMonth,
          time: rule.time,
          timezone: rule.timezone ?? null,
          actionKind: rule.actionKind,
          workflowId: rule.workflowId ?? null,
          workflowName: rule.workflowName ?? null,
          agentId: rule.agentId ?? null,
          agentName: rule.agentName ?? null,
          instructionText: rule.instructionText ?? null,
          taskTitle: rule.taskTitle ?? null,
          taskProjectId: rule.taskProjectId ?? null,
          taskProjectName: rule.taskProjectName ?? null,
          taskAssigneeId: rule.taskAssigneeId ?? null,
          initialInputTemplate: rule.initialInputTemplate ?? null,
          deliveryNote: rule.deliveryNote,
          missPolicy: rule.missPolicy,
          createdBy: rule.createdBy,
        })
        .then((saved) => {
          set((s) => ({
            scheduleRules: s.scheduleRules.map((r) => (r.id === rule.id ? saved : r)),
          }));
          persistCurrent();
        })
        .catch(() => undefined);
      get().toast(i18n.t("automation:toasts.scheduleSaved"));
    },

    toggleScheduleRule: (ruleId, enabled) => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      set((s) => ({
        scheduleRules: s.scheduleRules.map((r) =>
          r.id !== ruleId
            ? r
            : {
                ...r,
                enabled,
                lastRunStatus: enabled
                  ? r.lastRunStatus === "paused"
                    ? "ok"
                    : r.lastRunStatus
                  : "paused",
                lastRunLabel: enabled
                  ? `已启用 · 下次：${formatScheduleTimeLabel(r)}`
                  : `已暂停 · ${r.createdBy === "chat" ? "来自对话创建" : "手动暂停"}`,
                updatedAt: Date.now(),
              }
        ),
      }));
      persistCurrent();
      void ipc.toggleSchedule(ruleId, enabled, spaceId).catch(() => undefined);
    },

    deleteScheduleRule: (ruleId) => {
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      set((s) => ({
        scheduleRules: s.scheduleRules.filter((r) => r.id !== ruleId),
        scheduleDrawerOpen: false,
        editingScheduleId: null,
      }));
      persistCurrent();
      void ipc.deleteSchedule(ruleId, spaceId).catch(() => undefined);
      get().toast(i18n.t("automation:toasts.scheduleDeleted"));
    },

    triggerScheduleOnce: (ruleId, isCatchUp = false) => {
      const rule = get().scheduleRules.find((r) => r.id === ruleId);
      if (!rule) return;
      const spaceId = get().activeSpaceId || DEFAULT_SPACE_ID;
      const label =
        rule.actionKind === "workflow"
          ? rule.workflowName || "工作流"
          : rule.actionKind === "chief_instruction"
            ? "主管定时指令"
            : rule.taskTitle || "定时任务";

      set((s) => ({
        scheduleRules: s.scheduleRules.map((r) =>
          r.id !== ruleId
            ? r
            : {
                ...r,
                lastRunStatus: "ok",
                lastRunLabel: isCatchUp
                  ? `刚刚已补跑成功 · 下次：${formatScheduleTimeLabel(r)}`
                  : `刚刚试跑成功 · 下次：${formatScheduleTimeLabel(r)}`,
                updatedAt: Date.now(),
              }
        ),
      }));
      persistCurrent();

      void ipc
        .triggerScheduleOnce(ruleId, { spaceId, isCatchUp })
        .then(async (res) => {
          set((s) => ({
            scheduleRules: s.scheduleRules.map((r) => (r.id === ruleId ? res.schedule : r)),
          }));
          if (res.workflowRunId) {
            const fetched = await ipc.getWorkflowRun(res.workflowRunId, spaceId);
            if (fetched) {
              mergeBackendRun(fetched);
              set({
                activeWorkflowRunId: fetched.id,
                activeWorkflowId: null,
              });
            }
          }
        })
        .catch(() => {
          if (rule.actionKind === "workflow" && rule.workflowId) {
            get().startWorkflowRun(rule.workflowId);
          }
        });

      get().toast(
        isCatchUp
          ? i18n.t("automation:toasts.scheduleCaughtUp", { name: label })
          : i18n.t("automation:toasts.scheduleTriggered", { name: label })
      );
    },
  };
};
