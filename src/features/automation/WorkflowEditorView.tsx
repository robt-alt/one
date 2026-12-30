import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  findStepById,
  flattenStepRefs,
} from "@/features/automation/automationHelpers";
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
  SparkIcon,
  SplitForkIcon,
} from "@/shared/ui/Icons";

type InsertTarget =
  | { scope: "trunk"; index: number; key: string }
  | { scope: "route"; conditionStepId: string; routeId: string; index: number; key: string };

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
  const reorderWorkflowTrunk = useAppStore((s) => s.reorderWorkflowTrunk);
  const applyNaturalEditToWorkflow = useAppStore((s) => s.applyNaturalEditToWorkflow);
  const startWorkflowRun = useAppStore((s) => s.startWorkflowRun);

  const flatRefs = useMemo(() => flattenStepRefs(workflow.steps), [workflow.steps]);

  const [selectedStepId, setSelectedStepId] = useState<string | null>(() => {
    const cond = workflow.steps.find((s) => s.kind === "condition");
    return cond?.id || workflow.steps[1]?.id || workflow.steps[0]?.id || null;
  });
  const [nlInput, setNlInput] = useState("");
  const [insertTarget, setInsertTarget] = useState<InsertTarget | null>(null);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [dragOverIndex, setDragOverIndex] = useState<number | null>(null);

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

  // Dismiss insert popover on outside click or Escape
  useEffect(() => {
    if (!insertTarget) return;
    const onPointerDown = (e: MouseEvent) => {
      if (popoverRef.current && !popoverRef.current.contains(e.target as Node)) {
        setInsertTarget(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setInsertTarget(null);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [insertTarget]);

  const selectedRef = useMemo(
    () => flatRefs.find((r) => r.step.id === selectedStepId) || null,
    [flatRefs, selectedStepId]
  );

  // Partial-run index range calculation
  const partialIndices = useMemo(() => {
    const sIdx = flatRefs.findIndex((r) => r.step.id === partialSelection.startStepId);
    const eIdx = flatRefs.findIndex((r) => r.step.id === partialSelection.endStepId);
    const start = sIdx >= 0 ? sIdx : 0;
    const end = eIdx >= start ? eIdx : flatRefs.length - 1;
    return { start, end };
  }, [flatRefs, partialSelection]);

  const getPartialState = (
    stepId: string,
    routeId?: string
  ): "start" | "end" | "mid" | "skip_before" | "skip_after" => {
    const idx = flatRefs.findIndex((r) => r.step.id === stepId);
    if (idx < 0) return "skip_after";
    const endRef = flatRefs[partialIndices.end];
    if (routeId && endRef?.routeId && endRef.routeId !== routeId) {
      return "skip_after";
    }
    if (idx === partialIndices.start) return "start";
    if (idx === partialIndices.end) return "end";
    if (idx < partialIndices.start) return "skip_before";
    if (idx > partialIndices.end) return "skip_after";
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

  const handleNlSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!nlInput.trim()) return;
    const nextSel = applyNaturalEditToWorkflow(workflow.id, nlInput);
    if (nextSel) setSelectedStepId(nextSel);
    setNlInput("");
  };

  const handleInsertKind = (kind: WorkflowStepKind) => {
    if (!insertTarget) return;
    const createdId = insertWorkflowStep(
      workflow.id,
      insertTarget.scope === "trunk"
        ? { scope: "trunk", index: insertTarget.index }
        : {
            scope: "route",
            conditionStepId: insertTarget.conditionStepId,
            routeId: insertTarget.routeId,
            index: insertTarget.index,
          },
      kind
    );
    setSelectedStepId(createdId);
    setInsertTarget(null);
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

    const label = t(`automation:editor.stepTags.${step.kind}` as never);
    const toneClass =
      isSelected && step.kind === "condition"
        ? "is-dark"
        : step.kind === "dynamic_agent" || step.kind === "condition"
          ? "is-indigo"
          : step.kind === "human_confirm"
            ? "is-amber"
            : step.kind === "parallel"
              ? "is-green"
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
              </div>
            </div>
          );
        })}

        {editorMode === "edit" && (
          <div className="auto-branch-add-anchor">
            <span className="auto-branch-drop-line is-short" aria-hidden="true" />
            <button
              type="button"
              className={`auto-add-step-pill ${insertTarget?.key === routeAddKey ? "is-open" : ""}`}
              onClick={() =>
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
          <strong className="auto-focus-title">
            {editorMode === "partial_run"
              ? t("automation:editor.partial.modeTitle")
              : workflow.name}
          </strong>
          {editorMode === "partial_run" && (
            <span className="auto-pill-accent">{t("automation:editor.partial.modeTip")}</span>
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
                onClick={() => startWorkflowRun(workflow.id, partialSelection)}
              >
                <PlayTriangleIcon size={10} />
                <span>{t("automation:editor.partial.startBtn")}</span>
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setInsertTarget(null);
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
        </div>
      </header>

      <div className="auto-editor-body">
        <div className="auto-flow-canvas">
          <div className="auto-flow-inner">
            {editorMode === "edit" && (
              <form className="auto-nl-bar" onSubmit={handleNlSubmit}>
                <SparkIcon size={14} className="auto-nl-ico" />
                <input
                  type="text"
                  value={nlInput}
                  onChange={(e) => setNlInput(e.target.value)}
                  placeholder={t("automation:editor.nlPlaceholder")}
                />
                {nlInput.trim().length > 0 && (
                  <button type="submit" className="btn btn-primary btn-sm">
                    {t("automation:editor.nlSubmit")}
                  </button>
                )}
              </form>
            )}

            <div className="auto-flow-tree">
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
                      draggable={editorMode === "edit"}
                      onDragStart={() => setDragIndex(idx)}
                      onDragOver={(e) => {
                        if (editorMode !== "edit" || dragIndex === null) return;
                        e.preventDefault();
                        setDragOverIndex(idx);
                      }}
                      onDragLeave={() => {
                        if (dragOverIndex === idx) setDragOverIndex(null);
                      }}
                      onDrop={(e) => {
                        e.preventDefault();
                        if (dragIndex !== null && dragIndex !== idx) {
                          reorderWorkflowTrunk(workflow.id, dragIndex, idx);
                        }
                        setDragIndex(null);
                        setDragOverIndex(null);
                      }}
                      onDragEnd={() => {
                        setDragIndex(null);
                        setDragOverIndex(null);
                      }}
                      className={`auto-step-card is-trunk ${isSelected ? "is-selected" : ""} ${
                        step.kind === "human_confirm" && editorMode === "edit" ? "is-human" : ""
                      } ${dragOverIndex === idx && dragIndex !== idx ? "is-drop-target" : ""} ${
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
                          ? handleCardClickInPartialMode(step.id)
                          : setSelectedStepId(step.id)
                      }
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
                    </div>

                    {step.kind === "condition" && step.routes && step.routes.length > 0 && (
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
                        <div
                          className="auto-branch-columns"
                          style={{
                            gridTemplateColumns: `repeat(${step.routes.length}, minmax(260px, 324px))`,
                          }}
                        >
                          {step.routes.map((route, rIdx) =>
                            renderBranchRouteColumn(step, route, rIdx, idx)
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                );
              })}

              {editorMode === "edit" &&
                workflow.steps[workflow.steps.length - 1]?.kind !== "condition" && (
                  <div className="auto-trunk-add-wrap">
                    <span className="auto-branch-drop-line is-short" aria-hidden="true" />
                    <button
                      type="button"
                      className={`auto-add-step-pill ${
                        insertTarget?.key === "trunk:end" ? "is-open" : ""
                      }`}
                      onClick={() =>
                        setInsertTarget((cur) =>
                          cur?.key === "trunk:end"
                            ? null
                            : { scope: "trunk", index: workflow.steps.length, key: "trunk:end" }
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
        />
      </div>
    </div>
  );
};
