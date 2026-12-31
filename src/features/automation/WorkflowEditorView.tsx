import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  findStepById,
  flattenStepRefs,
  resolveWorkflowLifecycle,
  sortConditionRoutesForDisplay,
  validatePartialSelection,
} from "@/features/automation/automationHelpers";
import { useWorkflowCanvasZoom } from "@/features/automation/useWorkflowCanvasZoom";
import { useWorkflowStepDrag } from "@/features/automation/useWorkflowStepDrag";
import {
  buildWirePath,
  useWorkflowWirePull,
  type WirePullIntent,
} from "@/features/automation/useWorkflowWirePull";
import { WorkflowStepInspector } from "@/features/automation/WorkflowStepInspector";
import type {
  PartialRunSelection,
  WorkflowBranchRoute,
  WorkflowDefinition,
  WorkflowStep,
  WorkflowStepKind,
} from "@/shared/types/domain";
import {
  ArrowLeftIcon,
  BranchIcon,
  GripDotsIcon,
  PlayTriangleIcon,
  PlugToolIcon,
  PlusIcon,
  RightPanelToggleIcon,
  SparkIcon,
  SplitForkIcon,
} from "@/shared/ui/Icons";

type InsertTarget =
  | { scope: "trunk"; index: number; key: string }
  | { scope: "route"; conditionStepId: string; routeId: string; index: number; key: string }
  | { scope: "parallel_branch"; parallelStepId: string; branchId: string; index: number; key: string };

interface WorkflowEditorViewProps {
  workflow: WorkflowDefinition;
}

/**
 * 08-B / 08-D / 08-E · Focus-mode Workflow Editor:
 * - Natural-language AI authoring bar on top
 * - Structured vertical trunk + clean orthogonal conditional branch fork
 * - Inline connector "+" & branch-end "+ 步骤" 5-block insert popover
 * - Drag-and-drop trunk reordering
 * - Seamless "选范围试跑" (partial start/end range) interactive mode
 */
export const WorkflowEditorView: React.FC<WorkflowEditorViewProps> = ({ workflow }) => {
  const { t } = useTranslation(["automation", "common"]);
  const editorMode = useAppStore((s) => s.workflowEditorMode);
  const closeWorkflowEditor = useAppStore((s) => s.closeWorkflowEditor);
  const setWorkflowEditorMode = useAppStore((s) => s.setWorkflowEditorMode);
  const insertWorkflowStep = useAppStore((s) => s.insertWorkflowStep);
  const splitWorkflowTrunkBranch = useAppStore((s) => s.splitWorkflowTrunkBranch);
  const appendWorkflowConditionRoute = useAppStore((s) => s.appendWorkflowConditionRoute);
  const appendWorkflowParallelLane = useAppStore((s) => s.appendWorkflowParallelLane);
  const reorderWorkflowTrunk = useAppStore((s) => s.reorderWorkflowTrunk);
  const updateWorkflow = useAppStore((s) => s.updateWorkflow);
  const publishWorkflow = useAppStore((s) => s.publishWorkflow);
  const applyNaturalEditToWorkflow = useAppStore((s) => s.applyNaturalEditToWorkflow);
  const startWorkflowRun = useAppStore((s) => s.startWorkflowRun);

  const flatRefs = useMemo(() => flattenStepRefs(workflow.steps), [workflow.steps]);
  const isDraft = resolveWorkflowLifecycle(workflow) === "draft";

  const [selectedStepId, setSelectedStepId] = useState<string | null>(() => {
    const cond = workflow.steps.find((s) => s.kind === "condition");
    return cond?.id || workflow.steps[1]?.id || workflow.steps[0]?.id || null;
  });
  const [nlInput, setNlInput] = useState("");
  const [nlBusy, setNlBusy] = useState(false);
  const [titleDraft, setTitleDraft] = useState(workflow.name);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [insertTarget, setInsertTarget] = useState<InsertTarget | null>(null);

  const [partialSelection, setPartialSelection] = useState<PartialRunSelection>(() => {
    const startId = flatRefs[1]?.step.id || flatRefs[0]?.step.id || null;
    const confirmRef = flatRefs.find((r) => r.step.kind === "human_confirm");
    const endId = confirmRef?.step.id || flatRefs[flatRefs.length - 1]?.step.id || null;
    return {
      startStepId: startId,
      endStepId: endId,
      replacementFileName: "本周会议要点.md",
      replacementFileSize: "4.2 KB",
    };
  });

  const popoverRef = useRef<HTMLDivElement>(null);
  const wirePopoverRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const treeRef = useRef<HTMLDivElement>(null);

  const {
    zoom,
    zoomPercent,
    naturalSize,
    canZoomIn,
    canZoomOut,
    zoomIn,
    zoomOut,
    resetZoom,
    fitToCanvas,
  } = useWorkflowCanvasZoom({
    canvasRef,
    contentRef,
    measureKey: `${workflow.id}:${workflow.version}:${editorMode}`,
  });

  const { wireState, startWirePull, setWireIntent, cancelWire } = useWorkflowWirePull({
    enabled: editorMode === "edit",
    canvasRef,
    onPullActivate: () => setInsertTarget(null),
  });

  const { activeDrag, ghostRef, justDraggedRef, startStepDrag } = useWorkflowStepDrag({
    enabled: editorMode === "edit",
    stepCount: workflow.steps.length,
    treeRef,
    canvasRef,
    onDragStart: () => {
      setInsertTarget(null);
      cancelWire();
    },
    onReorder: (fromIdx, toIdx) => reorderWorkflowTrunk(workflow.id, fromIdx, toIdx),
  });

  useEffect(() => {
    setTitleDraft(workflow.name);
  }, [workflow.id, workflow.name]);

  const commitTitleDraft = () => {
    const clean = titleDraft.trim();
    if (!clean) {
      setTitleDraft(workflow.name);
      return;
    }
    if (clean !== workflow.name) {
      updateWorkflow(workflow.id, (wf) => ({ ...wf, name: clean }));
    }
  };

  // Keep selected step valid when switching workflows or after deletions
  useEffect(() => {
    if (!findStepById(workflow.steps, selectedStepId)) {
      const fallback =
        workflow.steps.find((s) => s.kind === "condition") ||
        workflow.steps[0] ||
        null;
      setSelectedStepId(fallback?.id || null);
    }
  }, [workflow.id, workflow.steps, selectedStepId]);

  // Dismiss insert popover or dropped wire picker on outside click or Escape
  useEffect(() => {
    const hasDroppedWire = wireState?.status === "dropped";
    if (!insertTarget && !hasDroppedWire) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (insertTarget && popoverRef.current && !popoverRef.current.contains(target)) {
        setInsertTarget(null);
      }
      if (hasDroppedWire && wirePopoverRef.current && !wirePopoverRef.current.contains(target)) {
        cancelWire();
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setInsertTarget(null);
        if (hasDroppedWire) cancelWire();
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [insertTarget, wireState?.status]);

  const selectedRef = useMemo(
    () => flatRefs.find((r) => r.step.id === selectedStepId) || null,
    [flatRefs, selectedStepId]
  );

  // Partial-run validation & range calculation (`Audit #1`, `Canvas #2`)
  const partialCheck = useMemo(
    () => validatePartialSelection(workflow.steps, partialSelection),
    [workflow.steps, partialSelection]
  );
  const partialIndices = useMemo(
    () => ({
      start: partialCheck.startIndex,
      end: partialCheck.endIndex,
    }),
    [partialCheck]
  );

  const getPartialState = (
    stepId: string,
    _routeId?: string
  ): "start" | "end" | "mid" | "skip_before" | "skip_after" => {
    const idx = flatRefs.findIndex((r) => r.step.id === stepId);
    if (idx < 0) return "skip_after";
    if (idx === partialIndices.start) return "start";
    if (idx === partialIndices.end) return "end";
    if (idx < partialIndices.start) return "skip_before";
    if (idx > partialIndices.end) return "skip_after";
    if (!partialCheck.inScopeIds.has(stepId)) return "skip_after";
    return "mid";
  };

  const handleCardClickInPartialMode = (stepId: string) => {
    const clickedIdx = flatRefs.findIndex((r) => r.step.id === stepId);
    if (clickedIdx < 0) return;
    setPartialSelection((prev) => {
      const sIdx = flatRefs.findIndex((r) => r.step.id === prev.startStepId);
      const eIdx = flatRefs.findIndex((r) => r.step.id === prev.endStepId);
      if (clickedIdx < sIdx) {
        return { ...prev, startStepId: stepId };
      }
      if (clickedIdx === sIdx) {
        return { ...prev, endStepId: stepId };
      }
      if (clickedIdx === eIdx && sIdx < eIdx) {
        return { ...prev, startStepId: stepId };
      }
      return { ...prev, endStepId: stepId };
    });
  };

  const handleNlSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!nlInput.trim() || nlBusy) return;
    setNlBusy(true);
    try {
      const nextSel = await applyNaturalEditToWorkflow(workflow.id, nlInput);
      if (nextSel) setSelectedStepId(nextSel);
      setNlInput("");
    } finally {
      setNlBusy(false);
    }
  };

  const handleInsertKind = (kind: WorkflowStepKind) => {
    if (!insertTarget) return;
    const createdId = insertWorkflowStep(
      workflow.id,
      insertTarget.scope === "trunk"
        ? { scope: "trunk", index: insertTarget.index }
        : insertTarget.scope === "route"
          ? {
              scope: "route",
              conditionStepId: insertTarget.conditionStepId,
              routeId: insertTarget.routeId,
              index: insertTarget.index,
            }
          : {
              scope: "parallel_branch",
              parallelStepId: insertTarget.parallelStepId,
              branchId: insertTarget.branchId,
              index: insertTarget.index,
            },
      kind
    );
    setSelectedStepId(createdId);
    setInsertTarget(null);
  };

  const handleWireDropKind = (kind: WorkflowStepKind) => {
    if (!wireState) return;
    const { origin, intent } = wireState;
    let createdId: string;
    if (origin.kind === "trunk_append") {
      createdId = insertWorkflowStep(workflow.id, { scope: "trunk", index: origin.index }, kind);
    } else if (origin.kind === "trunk_after") {
      if (intent === "branch_parallel" || intent === "branch_condition") {
        createdId = splitWorkflowTrunkBranch(
          workflow.id,
          origin.afterIndex,
          kind,
          intent === "branch_condition" ? "condition" : "parallel"
        );
      } else {
        createdId = insertWorkflowStep(
          workflow.id,
          { scope: "trunk", index: origin.afterIndex + 1 },
          kind
        );
      }
    } else if (origin.kind === "condition_route") {
      createdId = appendWorkflowConditionRoute(workflow.id, origin.conditionStepId, kind);
    } else if (origin.kind === "parallel_lane") {
      createdId = appendWorkflowParallelLane(workflow.id, origin.parallelStepId, kind);
    } else if (origin.kind === "parallel_branch_after") {
      if (intent === "branch_parallel" || intent === "branch_condition") {
        createdId = splitWorkflowTrunkBranch(
          workflow.id,
          {
            scope: "parallel_branch",
            parallelStepId: origin.parallelStepId,
            branchId: origin.branchId,
            afterIndex: origin.afterIndex,
          },
          kind,
          intent === "branch_condition" ? "condition" : "parallel"
        );
      } else {
        createdId = insertWorkflowStep(
          workflow.id,
          {
            scope: "parallel_branch",
            parallelStepId: origin.parallelStepId,
            branchId: origin.branchId,
            index: origin.index,
          },
          kind
        );
      }
    } else {
      if (intent === "branch_parallel" || intent === "branch_condition") {
        createdId = splitWorkflowTrunkBranch(
          workflow.id,
          {
            scope: "route",
            conditionStepId: origin.conditionStepId,
            routeId: origin.routeId,
            afterIndex: origin.afterIndex,
          },
          kind,
          intent === "branch_condition" ? "condition" : "parallel"
        );
      } else {
        createdId = insertWorkflowStep(
          workflow.id,
          {
            scope: "route",
            conditionStepId: origin.conditionStepId,
            routeId: origin.routeId,
            index: origin.index,
          },
          kind
        );
      }
    }
    setSelectedStepId(createdId);
    cancelWire();
  };

  const getWireIntentTone = (intent: WirePullIntent): "parallel" | "branch" | "default" => {
    if (intent === "branch_parallel" || intent === "add_parallel_lane") return "parallel";
    if (intent === "branch_condition" || intent === "add_route") return "branch";
    return "default";
  };

  const getWireIntentTip = (intent: WirePullIntent) => {
    if (intent === "branch_parallel") return t("automation:editor.wire.dropBranchParallel");
    if (intent === "branch_condition") return t("automation:editor.wire.dropBranchCondition");
    if (intent === "add_parallel_lane") return t("automation:editor.wire.dropParallelLane");
    if (intent === "add_route") return t("automation:editor.wire.dropRoute");
    if (intent === "insert") return t("automation:editor.wire.dropInsert");
    return t("automation:editor.wire.dropAppend");
  };

  const getWirePickerHeader = (intent: WirePullIntent) => {
    if (intent === "branch_parallel") return t("automation:editor.wire.pickerBranchParallel");
    if (intent === "branch_condition") return t("automation:editor.wire.pickerBranchCondition");
    if (intent === "add_parallel_lane") return t("automation:editor.wire.pickerParallelLane");
    if (intent === "add_route") return t("automation:editor.wire.pickerRoute");
    if (intent === "insert") return t("automation:editor.wire.pickerInsert");
    return t("automation:editor.wire.pickerAppend");
  };

  const insertOptions: Array<{
    kind: WorkflowStepKind;
    title: string;
    desc: string;
    tone: string;
    icon: React.ReactNode;
  }> = [
    {
      kind: "tool",
      title: t("automation:editor.insertMenu.toolTitle"),
      desc: t("automation:editor.insertMenu.toolDesc"),
      tone: "neutral",
      icon: <PlugToolIcon size={13.5} />,
    },
    {
      kind: "dynamic_agent",
      title: t("automation:editor.insertMenu.agentTitle"),
      desc: t("automation:editor.insertMenu.agentDesc"),
      tone: "indigo",
      icon: <SparkIcon size={13.5} />,
    },
    {
      kind: "condition",
      title: t("automation:editor.insertMenu.conditionTitle"),
      desc: t("automation:editor.insertMenu.conditionDesc"),
      tone: "blue",
      icon: <SplitForkIcon size={13.5} />,
    },
    {
      kind: "parallel",
      title: t("automation:editor.insertMenu.parallelTitle"),
      desc: t("automation:editor.insertMenu.parallelDesc"),
      tone: "green",
      icon: <BranchIcon size={13.5} />,
    },
    {
      kind: "human_confirm",
      title: t("automation:editor.insertMenu.confirmTitle"),
      desc: t("automation:editor.insertMenu.confirmDesc"),
      tone: "amber",
      icon: <span className="auto-menu-amber-dot" aria-hidden="true" />,
    },
    {
      kind: "task",
      title: t("automation:editor.insertMenu.taskTitle"),
      desc: t("automation:editor.insertMenu.taskDesc"),
      tone: "indigo",
      icon: <PlugToolIcon size={13.5} />,
    },
    {
      kind: "workflow",
      title: t("automation:editor.insertMenu.workflowTitle"),
      desc: t("automation:editor.insertMenu.workflowDesc"),
      tone: "blue",
      icon: <SplitForkIcon size={13.5} />,
    },
  ];

  const renderInsertPopover = () => (
    <div ref={popoverRef} className="auto-insert-popover" role="menu">
      {insertOptions.map((opt) => (
        <button
          key={opt.kind}
          type="button"
          role="menuitem"
          className="auto-insert-option"
          onClick={() => handleInsertKind(opt.kind)}
        >
          <span className={`auto-insert-opt-ico is-${opt.tone}`} aria-hidden="true">
            {opt.icon}
          </span>
          <span className="auto-insert-opt-copy">
            <strong>{opt.title}</strong>
            <span>{opt.desc}</span>
          </span>
        </button>
      ))}
    </div>
  );

  const renderTagPill = (step: WorkflowStep, isSelected: boolean, rangeState?: string) => {
    if (editorMode === "partial_run" && rangeState) {
      if (rangeState === "start") {
        return <span className="auto-step-pill is-start">{t("automation:editor.partial.badgeStart")}</span>;
      }
      if (rangeState === "end") {
        return <span className="auto-step-pill is-end">{t("automation:editor.partial.badgeEnd")}</span>;
      }
      if (rangeState === "mid") {
        return <span className="auto-step-pill is-run">{t("automation:editor.partial.badgeRun")}</span>;
      }
      return (
        <span className="auto-step-pill is-skip">
          {rangeState === "skip_before"
            ? t("automation:editor.partial.badgeSkip")
            : t("automation:editor.partial.badgeNoRun")}
        </span>
      );
    }

    const label = t(`automation:editor.stepTags.${step.kind}` as never, {
      defaultValue: step.kind,
    });
    const toneClass =
      isSelected && step.kind === "condition"
        ? "is-dark"
        : step.kind === "dynamic_agent" || step.kind === "condition" || step.kind === "task"
          ? "is-indigo"
          : step.kind === "human_confirm"
            ? "is-amber"
            : step.kind === "parallel"
              ? "is-green"
              : step.kind === "workflow"
                ? "is-indigo"
                : "is-neutral";
    return <span className={`auto-step-pill ${toneClass}`}>{label}</span>;
  };

  const renderBranchRouteColumn = (
    conditionStep: WorkflowStep,
    route: WorkflowBranchRoute,
    routeIdx: number,
    trunkIndex: number
  ) => {
    const suffix = String.fromCharCode(65 + routeIdx);
    const endRef = flatRefs[partialIndices.end];
    const isRouteActiveInPartial =
      editorMode === "partial_run" &&
      (!endRef?.routeId || endRef.routeId === route.id) &&
      partialIndices.end > flatRefs.findIndex((r) => r.step.id === conditionStep.id);

    const routeAddKey = `route:${conditionStep.id}:${route.id}:end`;

    return (
      <div
        key={route.id}
        className={`auto-branch-col ${
          editorMode === "partial_run"
            ? isRouteActiveInPartial
              ? "is-partial-active"
              : "is-partial-muted"
            : ""
        }`}
      >
        <div className="auto-branch-drop-line" aria-hidden="true" />
        <span
          className={`auto-branch-cond-pill ${
            editorMode === "partial_run"
              ? isRouteActiveInPartial
                ? "is-blue"
                : "is-muted"
              : route.tone === "amber"
                ? "is-amber"
                : "is-neutral"
          }`}
        >
          {route.label}
        </span>
        <div className="auto-branch-drop-line is-short" aria-hidden="true" />

        {route.steps.map((child, childIdx) => {
          const displayCode = `${trunkIndex + 1 + childIdx}${suffix}`;
          const isSelected = editorMode === "edit" && selectedStepId === child.id;
          const rangeState =
            editorMode === "partial_run" ? getPartialState(child.id, route.id) : undefined;
          const isSkip = rangeState === "skip_before" || rangeState === "skip_after";

          return (
            <div key={child.id} className="auto-branch-node-wrap">
              {childIdx > 0 && (
                <div className="auto-spine-seg">
                  <span className="auto-spine-line" />
                  {editorMode === "edit" && (
                    <span className="auto-spine-hint">
                      {route.steps[childIdx - 1]?.kind === "human_confirm"
                        ? t("automation:editor.confirmPassHint")
                        : child.inputHint || t("automation:editor.autoWireDefault")}
                    </span>
                  )}
                </div>
              )}

              <div
                role="button"
                tabIndex={0}
                className={`auto-step-card is-branch ${
                  isSelected ? "is-selected" : ""
                } ${child.kind === "human_confirm" && editorMode === "edit" ? "is-human" : ""} ${
                  rangeState === "start"
                    ? "is-partial-start"
                    : rangeState === "end"
                      ? "is-partial-end"
                      : isSkip
                        ? "is-partial-skip"
                        : ""
                }`}
                onClick={() =>
                  editorMode === "partial_run"
                    ? handleCardClickInPartialMode(child.id)
                    : setSelectedStepId(child.id)
                }
                onDoubleClick={() => {
                  if (editorMode === "edit") {
                    setSelectedStepId(child.id);
                    setInspectorOpen(true);
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    if (editorMode === "partial_run") {
                      handleCardClickInPartialMode(child.id);
                    } else {
                      setSelectedStepId(child.id);
                    }
                  }
                }}
              >
                <span
                  className={`auto-step-num ${
                    rangeState === "end"
                      ? "is-blue"
                      : isSelected
                        ? "is-dark"
                        : child.kind === "human_confirm" && !isSkip
                          ? "is-amber"
                          : ""
                  }`}
                >
                  {displayCode}
                </span>
                <div className="auto-step-copy">
                  <strong>{child.title}</strong>
                  <span>{child.subtitle}</span>
                </div>
                {renderTagPill(child, isSelected, rangeState)}
                {editorMode === "edit" && (
                  <button
                    type="button"
                    className={`auto-wire-port ${
                      childIdx === route.steps.length - 1 || isSelected ? "is-visible" : ""
                    } ${wireState?.origin.sourceStepId === child.id ? "is-active" : ""}`}
                    title={t("automation:editor.wire.portHint")}
                    aria-label={t("automation:editor.wire.portHint")}
                    onClick={(e) => e.stopPropagation()}
                    onPointerDown={(e) => {
                      if (child.kind === "condition") {
                        startWirePull(e, {
                          kind: "condition_route",
                          conditionStepId: child.id,
                          sourceStepId: child.id,
                        });
                        return;
                      }
                      if (child.kind === "parallel") {
                        startWirePull(e, {
                          kind: "parallel_lane",
                          parallelStepId: child.id,
                          sourceStepId: child.id,
                        });
                        return;
                      }
                      const nextChild = route.steps[childIdx + 1];
                      startWirePull(e, {
                        kind: "route_after",
                        conditionStepId: conditionStep.id,
                        routeId: route.id,
                        afterIndex: childIdx,
                        index: childIdx + 1,
                        sourceStepId: child.id,
                        isEnd: childIdx === route.steps.length - 1,
                        canSplitBranch: Boolean(
                          nextChild && nextChild.kind !== "condition" && nextChild.kind !== "parallel"
                        ),
                      });
                    }}
                  >
                    <PlusIcon size={8} />
                  </button>
                )}
              </div>
              {renderNestedFork(child, trunkIndex + childIdx)}
            </div>
          );
        })}

        {editorMode === "edit" && route.steps.length === 0 && (
          <div className="auto-branch-add-anchor">
            <span className="auto-branch-drop-line is-short" aria-hidden="true" />
            <button
              type="button"
              className={`auto-add-step-pill ${insertTarget?.key === routeAddKey ? "is-open" : ""}`}
              title={t("automation:editor.wire.portHint")}
              onPointerDown={(e) =>
                startWirePull(
                  e,
                  {
                    kind: "route_after",
                    conditionStepId: conditionStep.id,
                    routeId: route.id,
                    afterIndex: route.steps.length - 1,
                    index: route.steps.length,
                    sourceStepId: routeAddKey,
                    isEnd: true,
                    canSplitBranch: false,
                  },
                  () =>
                    setInsertTarget((cur) =>
                      cur?.key === routeAddKey
                        ? null
                        : {
                            scope: "route",
                            conditionStepId: conditionStep.id,
                            routeId: route.id,
                            index: route.steps.length,
                            key: routeAddKey,
                          }
                    )
                )
              }
            >
              <PlusIcon size={11} />
              <span>{t("automation:editor.addStepPill")}</span>
            </button>
            {insertTarget?.key === routeAddKey && renderInsertPopover()}
          </div>
        )}
      </div>
    );
  };

  const renderParallelLaneColumn = (
    parallelStep: WorkflowStep,
    lane: { id: string; label: string; steps: WorkflowStep[] },
    laneIdx: number,
    baseIndex: number
  ) => {
    const suffix = String.fromCharCode(65 + laneIdx);
    const laneAddKey = `par:${parallelStep.id}:${lane.id}:end`;

    return (
      <div key={lane.id} className="auto-branch-col is-parallel-col">
        <div className="auto-branch-drop-line is-parallel" aria-hidden="true" />
        <span className="auto-branch-cond-pill is-green">{lane.label}</span>
        <div className="auto-branch-drop-line is-short is-parallel" aria-hidden="true" />

        {lane.steps.map((child, childIdx) => {
          const displayCode = `${baseIndex + 1 + childIdx}${suffix}`;
          const isSelected = editorMode === "edit" && selectedStepId === child.id;
          const rangeState =
            editorMode === "partial_run" ? getPartialState(child.id, lane.id) : undefined;
          const isSkip = rangeState === "skip_before" || rangeState === "skip_after";

          return (
            <div key={child.id} className="auto-branch-node-wrap">
              {childIdx > 0 && (
                <div className="auto-spine-seg">
                  <span className="auto-spine-line" />
                  {editorMode === "edit" && (
                    <span className="auto-spine-hint">
                      {child.inputHint || t("automation:editor.autoWireDefault")}
                    </span>
                  )}
                </div>
              )}

              <div
                role="button"
                tabIndex={0}
                className={`auto-step-card is-branch ${
                  isSelected ? "is-selected" : ""
                } ${child.kind === "human_confirm" && editorMode === "edit" ? "is-human" : ""} ${
                  rangeState === "start"
                    ? "is-partial-start"
                    : rangeState === "end"
                      ? "is-partial-end"
                      : isSkip
                        ? "is-partial-skip"
                        : ""
                }`}
                onClick={() =>
                  editorMode === "partial_run"
                    ? handleCardClickInPartialMode(child.id)
                    : setSelectedStepId(child.id)
                }
                onDoubleClick={() => {
                  if (editorMode === "edit") {
                    setSelectedStepId(child.id);
                    setInspectorOpen(true);
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    if (editorMode === "partial_run") {
                      handleCardClickInPartialMode(child.id);
                    } else {
                      setSelectedStepId(child.id);
                    }
                  }
                }}
              >
                <span
                  className={`auto-step-num ${
                    rangeState === "end"
                      ? "is-blue"
                      : isSelected
                        ? "is-dark"
                        : child.kind === "human_confirm" && !isSkip
                          ? "is-amber"
                          : ""
                  }`}
                >
                  {displayCode}
                </span>
                <div className="auto-step-copy">
                  <strong>{child.title}</strong>
                  <span>{child.subtitle}</span>
                </div>
                {renderTagPill(child, isSelected, rangeState)}
                {editorMode === "edit" && (
                  <button
                    type="button"
                    className={`auto-wire-port ${
                      childIdx === lane.steps.length - 1 || isSelected ? "is-visible" : ""
                    } ${wireState?.origin.sourceStepId === child.id ? "is-active" : ""}`}
                    title={t("automation:editor.wire.portHint")}
                    aria-label={t("automation:editor.wire.portHint")}
                    onClick={(e) => e.stopPropagation()}
                    onPointerDown={(e) => {
                      if (child.kind === "condition") {
                        startWirePull(e, {
                          kind: "condition_route",
                          conditionStepId: child.id,
                          sourceStepId: child.id,
                        });
                        return;
                      }
                      if (child.kind === "parallel") {
                        startWirePull(e, {
                          kind: "parallel_lane",
                          parallelStepId: child.id,
                          sourceStepId: child.id,
                        });
                        return;
                      }
                      const nextChild = lane.steps[childIdx + 1];
                      startWirePull(e, {
                        kind: "parallel_branch_after",
                        parallelStepId: parallelStep.id,
                        branchId: lane.id,
                        afterIndex: childIdx,
                        index: childIdx + 1,
                        sourceStepId: child.id,
                        isEnd: childIdx === lane.steps.length - 1,
                        canSplitBranch: Boolean(
                          nextChild && nextChild.kind !== "condition" && nextChild.kind !== "parallel"
                        ),
                      });
                    }}
                  >
                    <PlusIcon size={8} />
                  </button>
                )}
              </div>
              {renderNestedFork(child, baseIndex + childIdx)}
            </div>
          );
        })}

        {editorMode === "edit" && lane.steps.length === 0 && (
          <div className="auto-branch-add-anchor">
            <span className="auto-branch-drop-line is-short" aria-hidden="true" />
            <button
              type="button"
              className={`auto-add-step-pill ${insertTarget?.key === laneAddKey ? "is-open" : ""}`}
              title={t("automation:editor.wire.portHint")}
              onPointerDown={(e) =>
                startWirePull(
                  e,
                  {
                    kind: "parallel_branch_after",
                    parallelStepId: parallelStep.id,
                    branchId: lane.id,
                    afterIndex: -1,
                    index: 0,
                    sourceStepId: laneAddKey,
                    isEnd: true,
                    canSplitBranch: false,
                  },
                  () =>
                    setInsertTarget((cur) =>
                      cur?.key === laneAddKey
                        ? null
                        : {
                            scope: "parallel_branch",
                            parallelStepId: parallelStep.id,
                            branchId: lane.id,
                            index: 0,
                            key: laneAddKey,
                          }
                    )
                )
              }
            >
              <PlusIcon size={11} />
              <span>{t("automation:editor.addStepPill")}</span>
            </button>
            {insertTarget?.key === laneAddKey && renderInsertPopover()}
          </div>
        )}
      </div>
    );
  };

  const renderNestedFork = (step: WorkflowStep, baseIdx: number) => {
    if (step.kind === "condition" && step.routes && step.routes.length > 0) {
      return (
        <div className="auto-branch-fork">
          <div
            className={`auto-fork-stem ${
              editorMode === "partial_run" &&
              partialIndices.end > flatRefs.findIndex((r) => r.step.id === step.id)
                ? "is-partial-active"
                : ""
            }`}
            aria-hidden="true"
          />
          <div className="auto-branch-columns">
            {sortConditionRoutesForDisplay(step.routes).map((route, rIdx) =>
              renderBranchRouteColumn(step, route, rIdx, baseIdx)
            )}
          </div>
        </div>
      );
    }
    if (step.kind === "parallel" && step.parallelBranches && step.parallelBranches.length > 0) {
      return (
        <div className="auto-branch-fork is-parallel-fork">
          <div className="auto-fork-stem is-parallel" aria-hidden="true" />
          <div className="auto-branch-columns">
            {step.parallelBranches.map((lane, lIdx) =>
              renderParallelLaneColumn(step, lane, lIdx, baseIdx)
            )}
          </div>
        </div>
      );
    }
    return null;
  };

  return (
    <div className="auto-editor-shell one-view-enter">
      {/* Focus-mode top bar (single clean header, no double sidebar) */}
      <header className="auto-focus-topbar" data-tauri-drag-region>
        <div className="auto-focus-breadcrumb">
          <button
            type="button"
            className="auto-back-btn"
            onClick={() => {
              if (editorMode === "partial_run") {
                setWorkflowEditorMode("edit");
              } else {
                closeWorkflowEditor();
              }
            }}
          >
            <ArrowLeftIcon size={14} />
            <span>
              {editorMode === "partial_run"
                ? workflow.name
                : t("automation:editor.breadcrumbRoot")}
            </span>
          </button>
          <span className="apps-mkt-crumb-sep">/</span>
          {editorMode === "partial_run" ? (
            <strong className="auto-focus-title">{t("automation:editor.partial.modeTitle")}</strong>
          ) : (
            <input
              type="text"
              className="auto-focus-title-input"
              value={titleDraft}
              aria-label={t("automation:editor.nameLabel")}
              onChange={(e) => setTitleDraft(e.target.value)}
              onBlur={commitTitleDraft}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.currentTarget.blur();
                } else if (e.key === "Escape") {
                  setTitleDraft(workflow.name);
                  e.currentTarget.blur();
                }
              }}
            />
          )}
          {editorMode === "partial_run" && (
            <span className="auto-pill-accent">{t("automation:editor.partial.modeTip")}</span>
          )}
          {editorMode === "edit" && isDraft && (
            <span className="auto-draft-pill">{t("automation:overview.draftBadge")}</span>
          )}
        </div>

        <div className="auto-focus-actions">
          {editorMode === "partial_run" ? (
            <>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setWorkflowEditorMode("edit")}
              >
                {t("automation:editor.partial.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-primary btn-sm auto-play-btn"
                disabled={!partialCheck.valid}
                title={partialCheck.errorMessage}
                onClick={() => startWorkflowRun(workflow.id, partialSelection)}
              >
                <PlayTriangleIcon size={10} />
                <span>{t("automation:editor.partial.startBtn")}</span>
              </button>
            </>
          ) : (
            <>
              {isDraft && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    commitTitleDraft();
                    publishWorkflow(workflow.id);
                  }}
                >
                  {t("automation:editor.publishBtn")}
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setInsertTarget(null);
                  setInspectorOpen(true);
                  setWorkflowEditorMode("partial_run");
                }}
              >
                {t("automation:editor.partialRunBtn")}
              </button>
              <button
                type="button"
                className="btn btn-primary btn-sm auto-play-btn"
                onClick={() => startWorkflowRun(workflow.id)}
              >
                <PlayTriangleIcon size={10} />
                <span>{t("automation:editor.runBtn")}</span>
              </button>
            </>
          )}
          <button
            type="button"
            className={`auto-panel-toggle-btn ${inspectorOpen ? "is-active" : ""}`}
            title={
              inspectorOpen
                ? t("automation:editor.collapseInspector")
                : t("automation:editor.expandInspector")
            }
            aria-label={
              inspectorOpen
                ? t("automation:editor.collapseInspector")
                : t("automation:editor.expandInspector")
            }
            aria-expanded={inspectorOpen}
            onClick={() => setInspectorOpen((v) => !v)}
          >
            <RightPanelToggleIcon size={15} />
          </button>
        </div>
      </header>

      <div className="auto-editor-body">
        <div className={`auto-flow-stage ${inspectorOpen ? "" : "is-inspector-collapsed"}`}>
          <div className="auto-zoom-controls" role="toolbar" aria-label={t("automation:editor.zoomReset")}>
            <button
              type="button"
              className="auto-zoom-btn"
              disabled={!canZoomOut}
              title={t("automation:editor.zoomOut")}
              aria-label={t("automation:editor.zoomOut")}
              onClick={zoomOut}
            >
              −
            </button>
            <button
              type="button"
              className="auto-zoom-readout"
              title={t("automation:editor.zoomReset")}
              onClick={resetZoom}
            >
              {zoomPercent}%
            </button>
            <button
              type="button"
              className="auto-zoom-btn"
              disabled={!canZoomIn}
              title={t("automation:editor.zoomIn")}
              aria-label={t("automation:editor.zoomIn")}
              onClick={zoomIn}
            >
              +
            </button>
            <span className="auto-zoom-sep" aria-hidden="true" />
            <button
              type="button"
              className="auto-zoom-fit-btn"
              title={t("automation:editor.zoomFit")}
              onClick={fitToCanvas}
            >
              {t("automation:editor.zoomFit")}
            </button>
          </div>

          {editorMode === "edit" && (
            <div className="auto-nl-float-wrap">
              <form className="auto-nl-bar" onSubmit={handleNlSubmit}>
                <input
                  type="text"
                  value={nlInput}
                  disabled={nlBusy}
                  onChange={(e) => setNlInput(e.target.value)}
                  placeholder={t("automation:editor.nlPlaceholder")}
                />
                {nlInput.trim().length > 0 && (
                  <button type="submit" className="btn btn-primary btn-sm" disabled={nlBusy}>
                    {nlBusy ? t("automation:editor.nlApplying") : t("automation:editor.nlSubmit")}
                  </button>
                )}
              </form>
            </div>
          )}

          <div ref={canvasRef} className="auto-flow-canvas">
            <div
              className={`auto-flow-zoom-box ${zoom !== 1 ? "is-scaled" : ""}`}
              style={
                zoom !== 1 && naturalSize.width > 0 && naturalSize.height > 0
                  ? {
                      width: Math.ceil(naturalSize.width * zoom),
                      height: Math.ceil(naturalSize.height * zoom),
                    }
                  : undefined
              }
            >
              <div
                ref={contentRef}
                className={`auto-flow-inner ${editorMode === "edit" ? "has-floating-nl" : ""} ${
                  zoom !== 1 ? "is-scaled" : ""
                }`}
                style={
                  zoom !== 1
                    ? {
                        transform: `translateX(-50%) scale(${zoom})`,
                      }
                    : undefined
                }
              >
                <div ref={treeRef} className={`auto-flow-tree ${activeDrag ? "is-dragging-any" : ""}`}>
              {workflow.steps.map((step, idx) => {
                const isSelected = editorMode === "edit" && selectedStepId === step.id;
                const rangeState =
                  editorMode === "partial_run" ? getPartialState(step.id) : undefined;
                const isSkip = rangeState === "skip_before" || rangeState === "skip_after";
                const betweenKey = `trunk:${idx}`;

                const prevInRange =
                  editorMode === "partial_run" &&
                  idx > 0 &&
                  idx > partialIndices.start &&
                  idx <= partialIndices.end;

                return (
                  <div key={step.id} className="auto-trunk-block">
                    {idx > 0 && (
                      <div
                        className={`auto-spine-seg ${prevInRange ? "is-partial-active" : ""}`}
                      >
                        <span className="auto-spine-line" />
                        {editorMode === "edit" && (
                          <div className="auto-spine-insert-wrap">
                            <button
                              type="button"
                              className={`auto-spine-plus-btn ${
                                insertTarget?.key === betweenKey ? "is-open" : ""
                              }`}
                              title={t("automation:editor.hoverInsertHint")}
                              aria-label={t("automation:editor.hoverInsertHint")}
                              onClick={() =>
                                setInsertTarget((cur) =>
                                  cur?.key === betweenKey
                                    ? null
                                    : { scope: "trunk", index: idx, key: betweenKey }
                                )
                              }
                            >
                              <PlusIcon size={10} />
                            </button>
                            {insertTarget?.key === betweenKey && renderInsertPopover()}
                          </div>
                        )}
                        <span className={`auto-spine-hint ${prevInRange ? "is-active" : ""}`}>
                          {prevInRange
                            ? t("automation:editor.partial.activePath")
                            : step.inputHint
                              ? `${t("automation:editor.autoWireDefault")} · ${step.inputHint}`
                              : t("automation:editor.autoWireDefault")}
                        </span>
                      </div>
                    )}

                    <div
                      role="button"
                      tabIndex={0}
                      data-wf-trunk-idx={idx}
                      onPointerDown={(e) => startStepDrag(e, step, idx)}
                      className={`auto-step-card is-trunk ${isSelected ? "is-selected" : ""} ${
                        step.kind === "human_confirm" && editorMode === "edit" ? "is-human" : ""
                      } ${activeDrag?.fromIndex === idx ? "is-dragging" : ""} ${
                        activeDrag?.targetIndex === idx && activeDrag.position === "before"
                          ? "is-drop-before"
                          : activeDrag?.targetIndex === idx && activeDrag.position === "after"
                            ? "is-drop-after"
                            : ""
                      } ${
                        rangeState === "start"
                          ? "is-partial-start"
                          : rangeState === "end"
                            ? "is-partial-end"
                            : isSkip
                              ? "is-partial-skip"
                              : ""
                      }`}
                      onClick={() => {
                        if (justDraggedRef.current) return;
                        if (editorMode === "partial_run") {
                          handleCardClickInPartialMode(step.id);
                        } else {
                          setSelectedStepId(step.id);
                        }
                      }}
                      onDoubleClick={() => {
                        if (editorMode === "edit") {
                          setSelectedStepId(step.id);
                          setInspectorOpen(true);
                        }
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          if (editorMode === "partial_run") {
                            handleCardClickInPartialMode(step.id);
                          } else {
                            setSelectedStepId(step.id);
                          }
                        }
                      }}
                    >
                      {editorMode === "edit" && (
                        <span className="auto-drag-grip" aria-hidden="true">
                          <GripDotsIcon size={11} />
                        </span>
                      )}
                      <span
                        className={`auto-step-num ${
                          rangeState === "start" || isSelected
                            ? "is-dark"
                            : rangeState === "end"
                              ? "is-blue"
                              : step.kind === "human_confirm" && !isSkip
                                ? "is-amber"
                                : ""
                        }`}
                      >
                        {step.kind === "condition" ? (
                          <SplitForkIcon size={12.5} />
                        ) : step.kind === "parallel" ? (
                          <BranchIcon size={12.5} />
                        ) : (
                          idx + 1
                        )}
                      </span>

                      <div className="auto-step-copy">
                        <strong>{step.title}</strong>
                        <span>{step.subtitle}</span>
                      </div>

                      {renderTagPill(step, isSelected, rangeState)}

                      {editorMode === "edit" && (
                        <button
                          type="button"
                          className={`auto-wire-port ${
                            idx === workflow.steps.length - 1 || isSelected ? "is-visible" : ""
                          } ${wireState?.origin.sourceStepId === step.id ? "is-active" : ""}`}
                          title={t("automation:editor.wire.portHint")}
                          aria-label={t("automation:editor.wire.portHint")}
                          onClick={(e) => e.stopPropagation()}
                          onPointerDown={(e) => {
                            const isLast = idx === workflow.steps.length - 1;
                            const nextStep = workflow.steps[idx + 1];
                            if (step.kind === "condition") {
                              startWirePull(e, {
                                kind: "condition_route",
                                conditionStepId: step.id,
                                sourceStepId: step.id,
                              });
                              return;
                            }
                            if (step.kind === "parallel") {
                              startWirePull(e, {
                                kind: "parallel_lane",
                                parallelStepId: step.id,
                                sourceStepId: step.id,
                              });
                              return;
                            }
                            startWirePull(
                              e,
                              isLast
                                ? {
                                    kind: "trunk_append",
                                    index: workflow.steps.length,
                                    sourceStepId: step.id,
                                  }
                                : {
                                    kind: "trunk_after",
                                    afterIndex: idx,
                                    sourceStepId: step.id,
                                    canSplitBranch: Boolean(
                                      nextStep &&
                                        nextStep.kind !== "condition" &&
                                        nextStep.kind !== "parallel"
                                    ),
                                  }
                            );
                          }}
                        >
                          <PlusIcon size={8} />
                        </button>
                      )}
                    </div>

                    {renderNestedFork(step, idx)}
                  </div>
                );
              })}

              {editorMode === "edit" &&
                workflow.steps.length > 0 &&
                (workflow.steps[workflow.steps.length - 1].kind === "condition" ||
                  workflow.steps[workflow.steps.length - 1].kind === "parallel") && (
                  <div className="auto-trunk-add-wrap auto-trunk-continue-wrap">
                    <span className="auto-branch-drop-line is-short" aria-hidden="true" />
                    <button
                      type="button"
                      className={`auto-add-step-pill ${
                        insertTarget?.key === "trunk:continue_end" ? "is-open" : ""
                      }`}
                      onClick={() =>
                        setInsertTarget((cur) =>
                          cur?.key === "trunk:continue_end"
                            ? null
                            : {
                                scope: "trunk",
                                index: workflow.steps.length,
                                key: "trunk:continue_end",
                              }
                        )
                      }
                    >
                      <PlusIcon size={11} />
                      <span>{t("automation:editor.continueTrunkAfterBranch")}</span>
                    </button>
                    {insertTarget?.key === "trunk:continue_end" && renderInsertPopover()}
                  </div>
                )}

              {editorMode === "edit" && workflow.steps.length === 0 && (
                <div className="auto-trunk-add-wrap">
                  <button
                    type="button"
                    className={`auto-add-step-pill ${
                      insertTarget?.key === "trunk:end" ? "is-open" : ""
                    }`}
                    onClick={() =>
                      setInsertTarget((cur) =>
                        cur?.key === "trunk:end"
                          ? null
                          : { scope: "trunk", index: 0, key: "trunk:end" }
                      )
                    }
                  >
                    <PlusIcon size={11} />
                    <span>{t("automation:editor.addStepPill")}</span>
                  </button>
                  {insertTarget?.key === "trunk:end" && renderInsertPopover()}
                </div>
              )}
              </div>
            </div>
            </div>
          </div>
        </div>

        <div className={`auto-inspector-shell ${inspectorOpen ? "is-open" : "is-collapsed"}`}>
          <WorkflowStepInspector
            workflow={workflow}
            selectedStep={selectedRef?.step || null}
            selectedDisplayCode={selectedRef?.displayCode || "1"}
            editorMode={editorMode}
            partialSelection={partialSelection}
            onChangePartialSelection={(patch) =>
              setPartialSelection((prev) => ({ ...prev, ...patch }))
            }
            onDeletedStep={() => setSelectedStepId(workflow.steps[0]?.id || null)}
            onCollapse={() => setInspectorOpen(false)}
          />
        </div>
      </div>

      {activeDrag && (
        <div ref={ghostRef} className="auto-drag-ghost" aria-hidden="true">
          <span className="auto-step-num is-dark">{activeDrag.fromIndex + 1}</span>
          <span className="auto-drag-ghost-title">{activeDrag.step.title}</span>
        </div>
      )}

      {wireState && (() => {
        const wireTone = getWireIntentTone(wireState.intent);
        const toneCls =
          wireTone === "parallel" ? "is-parallel" : wireTone === "branch" ? "is-branch" : "";
        const isSplittable =
          wireState.intent === "branch_parallel" || wireState.intent === "branch_condition";

        return (
          <>
            <svg className="auto-wire-overlay" aria-hidden="true">
              <path
                className={`auto-wire-path ${wireState.status === "pulling" ? "is-pulling" : "is-pinned"} ${toneCls}`}
                d={buildWirePath(
                  wireState.originX,
                  wireState.originY,
                  wireState.curX,
                  wireState.curY
                )}
              />
              <circle
                className={`auto-wire-dot-origin ${toneCls}`}
                cx={wireState.originX}
                cy={wireState.originY}
                r={4.5}
              />
              <circle
                className={`auto-wire-dot-end ${toneCls}`}
                cx={wireState.curX}
                cy={wireState.curY}
                r={5}
              />
            </svg>

            {wireState.status === "pulling" && (
              <div
                className={`auto-wire-tip-pill ${toneCls}`}
                style={{
                  transform: `translate3d(${Math.round(wireState.curX + 14)}px, ${Math.round(wireState.curY - 14)}px, 0)`,
                }}
                aria-hidden="true"
              >
                {getWireIntentTip(wireState.intent)}
              </div>
            )}

            {wireState.status === "dropped" && (
              <div
                ref={wirePopoverRef}
                className="auto-insert-popover is-wire-drop"
                role="menu"
                style={{ left: wireState.menuLeft, top: wireState.menuTop }}
              >
                {isSplittable ? (
                  <div className="auto-wire-fork-bar">
                    <div className="auto-wire-fork-seg" role="tablist">
                      <button
                        type="button"
                        role="tab"
                        aria-selected={wireState.intent === "branch_parallel"}
                        className={`auto-wire-fork-opt ${
                          wireState.intent === "branch_parallel" ? "is-active is-parallel" : ""
                        }`}
                        onClick={() => setWireIntent("branch_parallel")}
                      >
                        {t("automation:editor.wire.forkSwitchParallel")}
                      </button>
                      <button
                        type="button"
                        role="tab"
                        aria-selected={wireState.intent === "branch_condition"}
                        className={`auto-wire-fork-opt ${
                          wireState.intent === "branch_condition" ? "is-active is-branch" : ""
                        }`}
                        onClick={() => setWireIntent("branch_condition")}
                      >
                        {t("automation:editor.wire.forkSwitchCondition")}
                      </button>
                    </div>
                  </div>
                ) : (
                  <div className="auto-wire-picker-head">
                    <span className={`auto-wire-picker-dot ${toneCls}`} aria-hidden="true" />
                    <span>{getWirePickerHeader(wireState.intent)}</span>
                  </div>
                )}
                {insertOptions.map((opt) => (
                  <button
                    key={opt.kind}
                    type="button"
                    role="menuitem"
                    className="auto-insert-option"
                    onClick={() => handleWireDropKind(opt.kind)}
                  >
                    <span className={`auto-insert-opt-ico is-${opt.tone}`} aria-hidden="true">
                      {opt.icon}
                    </span>
                    <span className="auto-insert-opt-copy">
                      <strong>{opt.title}</strong>
                      <span>{opt.desc}</span>
                    </span>
                  </button>
                ))}
              </div>
            )}
          </>
        );
      })()}
    </div>
  );
};
