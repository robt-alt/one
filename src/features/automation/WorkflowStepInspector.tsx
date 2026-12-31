import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  canDeleteWorkflowStep,
  makeId,
  resolveWorkflowHarnessLabel,
  sortConditionRoutesForDisplay,
  validatePartialSelection,
} from "@/features/automation/automationHelpers";
import type {
  PartialRunSelection,
  WorkflowBranchRoute,
  WorkflowDefinition,
  WorkflowEditorMode,
  WorkflowRecoveryPolicy,
  WorkflowStep,
} from "@/shared/types/domain";
import { CheckIcon, CloseXIcon, FileTextIcon } from "@/shared/ui/Icons";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";

interface WorkflowStepInspectorProps {
  workflow: WorkflowDefinition;
  selectedStep: WorkflowStep | null;
  selectedDisplayCode: string;
  editorMode: WorkflowEditorMode;
  partialSelection: PartialRunSelection;
  onChangePartialSelection: (patch: Partial<PartialRunSelection>) => void;
  onDeletedStep: () => void;
  onCollapse?: () => void;
}

/**
 * Borderless Apple-Settings-style right inspector for `08-B / 08-D / 08-E`:
 * - Edit mode: plain-language step fields, AI Semantic / Fixed Rule branch config, and schedule toggles.
 * - Partial test-run mode: Start/End scope summary, replacement input file, and safety guarantees.
 */
export const WorkflowStepInspector: React.FC<WorkflowStepInspectorProps> = ({
  workflow,
  selectedStep,
  selectedDisplayCode,
  editorMode,
  partialSelection,
  onChangePartialSelection,
  onDeletedStep,
  onCollapse,
}) => {
  const { t } = useTranslation(["automation", "common"]);
  const updateWorkflow = useAppStore((s) => s.updateWorkflow);
  const updateWorkflowStep = useAppStore((s) => s.updateWorkflowStep);
  const removeWorkflowStep = useAppStore((s) => s.removeWorkflowStep);
  const convertWorkflowForkKind = useAppStore((s) => s.convertWorkflowForkKind);
  const settings = useAppStore((s) => s.settings);
  const providers = useAppStore((s) => s.providers);
  const agents = useAppStore((s) => s.agents);
  const allWorkflows = useAppStore((s) => s.workflows);

  const activeProviderLabel = resolveWorkflowHarnessLabel(workflow, settings, providers);
  const globalProviderLabel = resolveWorkflowHarnessLabel(null, settings, providers);
  const effectiveHarnessSelectValue =
    workflow.harnessConfig?.mode === "fixed" && workflow.harnessConfig.harness
      ? workflow.harnessConfig.harness
      : workflow.harnessPolicy &&
          workflow.harnessPolicy !== "follow_global" &&
          workflow.harnessPolicy !== "inherit"
        ? workflow.harnessPolicy
        : "follow_global";
  const effectiveRecoveryPolicy: WorkflowRecoveryPolicy =
    workflow.recoveryPolicy || "inherit";
  const sameSpaceSubWorkflows = allWorkflows.filter(
    (w) => w.id !== workflow.id && w.spaceId === workflow.spaceId
  );

  if (editorMode === "partial_run") {
    const partialCheck = validatePartialSelection(workflow.steps, partialSelection);
    const startRef = partialCheck.startRef;
    const endRef = partialCheck.endRef;
    const startIdx = partialCheck.startIndex;

    return (
      <aside className="auto-inspector">
        <div className="auto-inspector-head">
          <div className="auto-inspector-head-row">
            <h2>{t("automation:editor.partial.panelTitle")}</h2>
            {onCollapse && (
              <button
                type="button"
                className="auto-inspector-close-btn"
                title={t("automation:editor.collapseInspector")}
                aria-label={t("automation:editor.collapseInspector")}
                onClick={onCollapse}
              >
                <CloseXIcon size={14} />
              </button>
            )}
          </div>
          <p>{t("automation:editor.partial.panelSub")}</p>
        </div>

        {!partialCheck.valid && partialCheck.errorMessage && (
          <div className="auto-partial-error-banner" role="alert">
            {partialCheck.errorMessage}
          </div>
        )}

        <div className="auto-kv-list">
          <div className="auto-kv-row">
            <span className="auto-kv-label">{t("automation:editor.partial.startLabel")}</span>
            <div className="auto-kv-val">
              <strong>
                {startRef ? `步骤 ${startRef.displayCode} · ${startRef.step.title}` : "—"}
              </strong>
            </div>
          </div>
          <div className="auto-kv-row">
            <span className="auto-kv-label">{t("automation:editor.partial.endLabel")}</span>
            <div className="auto-kv-val">
              <strong className="is-accent">
                {endRef ? `步骤 ${endRef.displayCode} · ${endRef.step.title}` : "—"}
              </strong>
            </div>
          </div>
        </div>

        {startIdx > 0 && (
          <>
            <div className="auto-inspector-divider" />
            <div className="auto-inspector-section">
              <h3>{t("automation:editor.partial.replacementTitle")}</h3>
              <p className="auto-inspector-hint">{t("automation:editor.partial.replacementDesc")}</p>
              <label className="auto-file-chip">
                <FileTextIcon size={15} className="auto-file-chip-ico" />
                <div className="auto-file-chip-copy">
                  <strong>{partialSelection.replacementFileName}</strong>
                  <span>
                    {t("automation:editor.partial.replacementHint", {
                      size: partialSelection.replacementFileSize,
                    })}
                  </span>
                </div>
                <span className="auto-file-chip-action">
                  {t("automation:editor.partial.replacementChange")}
                </span>
                <input
                  type="file"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    if (!f) return;
                    const kb = Math.max(0.1, f.size / 1024).toFixed(1);
                    onChangePartialSelection({
                      replacementFileName: f.name,
                      replacementFileSize: `${kb} KB`,
                    });
                  }}
                />
              </label>
            </div>
          </>
        )}

        <div className="auto-inspector-divider" />

        <div className="auto-inspector-section">
          <h3>{t("automation:editor.partial.safetyTitle")}</h3>
          <ul className="auto-safety-list">
            <li>
              <span className="auto-safety-check" aria-hidden="true">
                <CheckIcon size={10} />
              </span>
              <span>{t("automation:editor.partial.safetyNoWrite")}</span>
            </li>
            <li>
              <span className="auto-safety-check" aria-hidden="true">
                <CheckIcon size={10} />
              </span>
              <span>{t("automation:editor.partial.safetySeparate")}</span>
            </li>
          </ul>
        </div>
      </aside>
    );
  }

  if (!selectedStep) {
    return (
      <aside className="auto-inspector">
        <div className="auto-inspector-head">
          <div className="auto-inspector-head-row">
            <h2>{workflow.name}</h2>
            {onCollapse && (
              <button
                type="button"
                className="auto-inspector-close-btn"
                title={t("automation:editor.collapseInspector")}
                aria-label={t("automation:editor.collapseInspector")}
                onClick={onCollapse}
              >
                <CloseXIcon size={14} />
              </button>
            )}
          </div>
          <p>{workflow.description}</p>
        </div>
      </aside>
    );
  }

  const kindLabel = t(`automation:editor.stepTags.${selectedStep.kind}` as never, {
    defaultValue: selectedStep.kind,
  });
  const canDeleteSelected = canDeleteWorkflowStep(workflow.steps, selectedStep.id);

  const handleHarnessChange = (value: string) => {
    updateWorkflow(workflow.id, (wf) =>
      value === "follow_global"
        ? {
            ...wf,
            harnessPolicy: "follow_global",
            harnessConfig: { mode: "inherit" },
          }
        : {
            ...wf,
            harnessPolicy: value,
            harnessConfig: { mode: "fixed", harness: value },
          }
    );
  };

  const handleRecoveryPolicyChange = (value: WorkflowRecoveryPolicy) => {
    updateWorkflow(workflow.id, (wf) => ({
      ...wf,
      recoveryPolicy: value,
    }));
  };

  const handleAddConditionRoute = () => {
    if (selectedStep.kind !== "condition") return;
    const newRoute: WorkflowBranchRoute = {
      id: makeId("route"),
      label: `条件 ${(selectedStep.routes?.length || 1)}`,
      conditionText: "填写命中此分支的自然语言条件或判断规则…",
      tone: "blue",
      steps: [],
    };
    updateWorkflowStep(workflow.id, selectedStep.id, (st) => {
      const existing = st.routes || [];
      const nonDefault = existing.filter((r) => !r.isDefault);
      const defaults = existing.filter((r) => r.isDefault);
      const routes = [...nonDefault, newRoute, ...defaults];
      return {
        ...st,
        subtitle: `AI 按内容自动分流 · ${routes.length} 条路线`,
        routes,
      };
    });
  };

  const handleUpdateRoute = (routeId: string, patch: Partial<WorkflowBranchRoute>) => {
    updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
      ...st,
      routes: (st.routes || []).map((r) => (r.id === routeId ? { ...r, ...patch } : r)),
    }));
  };

  const handleAddParallelLane = () => {
    if (selectedStep.kind !== "parallel") return;
    updateWorkflowStep(workflow.id, selectedStep.id, (st) => {
      const existing = st.parallelBranches || [];
      const next = [
        ...existing,
        {
          id: makeId("par"),
          label: `${t("automation:editor.wire.parallelLanePrefix")} ${existing.length + 1}`,
          steps: [],
        },
      ];
      return {
        ...st,
        subtitle: `同时执行 ${next.length} 条路线，完成后自动汇总`,
        parallelBranches: next,
      };
    });
  };

  const handleUpdateParallelLaneLabel = (laneId: string, label: string) => {
    updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
      ...st,
      parallelBranches: (st.parallelBranches || []).map((l) =>
        l.id === laneId ? { ...l, label } : l
      ),
    }));
  };

  return (
    <aside className="auto-inspector">
      <div className="auto-inspector-head">
        <div className="auto-inspector-head-row">
          <input
            type="text"
            className="auto-inspector-title-input"
            value={selectedStep.title}
            aria-label={t("automation:editor.inspector.titleLabel")}
            onChange={(e) =>
              updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                ...st,
                title: e.target.value,
              }))
            }
          />
          {onCollapse && (
            <button
              type="button"
              className="auto-inspector-close-btn"
              title={t("automation:editor.collapseInspector")}
              aria-label={t("automation:editor.collapseInspector")}
              onClick={onCollapse}
            >
              <CloseXIcon size={14} />
            </button>
          )}
        </div>
        <p>
          {selectedStep.kind === "condition"
            ? t("automation:editor.inspector.branchSubtitle")
            : selectedStep.kind === "parallel"
              ? t("automation:editor.inspector.parallelSubtitle")
              : t("automation:editor.inspector.stepMeta", {
                  num: selectedDisplayCode,
                  kind: kindLabel,
                })}
        </p>
      </div>

      {(selectedStep.kind === "condition" || selectedStep.kind === "parallel") && (
        <div className="auto-inspector-section">
          <span className="auto-field-label">{t("automation:editor.inspector.forkModeLabel")}</span>
          <div className="auto-segmented">
            <button
              type="button"
              className={`auto-seg-btn ${selectedStep.kind === "parallel" ? "active" : ""}`}
              onClick={() => convertWorkflowForkKind(workflow.id, selectedStep.id, "parallel")}
            >
              {t("automation:editor.inspector.forkModeParallel")}
            </button>
            <button
              type="button"
              className={`auto-seg-btn ${selectedStep.kind === "condition" ? "active" : ""}`}
              onClick={() => convertWorkflowForkKind(workflow.id, selectedStep.id, "condition")}
            >
              {t("automation:editor.inspector.forkModeCondition")}
            </button>
          </div>
        </div>
      )}

      {selectedStep.kind === "condition" ? (
        <>
          <div className="auto-inspector-section">
            <span className="auto-field-label">{t("automation:editor.inspector.judgeModeLabel")}</span>
            <div className="auto-segmented">
              <button
                type="button"
                className={`auto-seg-btn ${
                  (selectedStep.conditionMode || "ai_semantic") === "ai_semantic" ? "active" : ""
                }`}
                onClick={() =>
                  updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                    ...st,
                    conditionMode: "ai_semantic",
                  }))
                }
              >
                {t("automation:editor.inspector.judgeAi")}
              </button>
              <button
                type="button"
                className={`auto-seg-btn ${
                  selectedStep.conditionMode === "fixed_rule" ? "active" : ""
                }`}
                onClick={() =>
                  updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                    ...st,
                    conditionMode: "fixed_rule",
                  }))
                }
              >
                {t("automation:editor.inspector.judgeRule")}
              </button>
            </div>
          </div>

          <div className="auto-inspector-section">
            <div className="auto-section-inline-head">
              <span className="auto-field-label">{t("automation:editor.inspector.routesLabel")}</span>
              <button
                type="button"
                className="auto-accent-link"
                onClick={handleAddConditionRoute}
              >
                {t("automation:editor.inspector.addBranch")}
              </button>
            </div>

            <div className="auto-routes-editor">
              {sortConditionRoutesForDisplay(selectedStep.routes).map((route, idx) => (
                <div
                  key={route.id}
                  className={`auto-route-block ${idx > 0 ? "has-divider" : ""}`}
                >
                  <div className="auto-route-head">
                    <span
                      className={`apps-status-dot ${
                        route.isDefault ? "is-muted" : route.tone === "amber" ? "is-warn" : "is-ok"
                      }`}
                      aria-hidden="true"
                    />
                    <input
                      type="text"
                      className="auto-route-label-input"
                      value={route.label}
                      onChange={(e) => handleUpdateRoute(route.id, { label: e.target.value })}
                    />
                  </div>

                  {!route.isDefault && (
                    <textarea
                      className="auto-soft-textarea"
                      rows={2}
                      value={route.conditionText}
                      onChange={(e) =>
                        handleUpdateRoute(route.id, { conditionText: e.target.value })
                      }
                    />
                  )}

                  <p className="auto-route-target-hint">
                    {route.isDefault
                      ? t("automation:editor.inspector.routeDefaultPrefix")
                      : t("automation:editor.inspector.routeHitPrefix")}
                    {route.steps[0]?.title || t("automation:editor.inspector.routeEmptyTarget")}
                  </p>
                </div>
              ))}
            </div>
          </div>

          <div className="auto-inspector-divider" />

          <div className="auto-kv-list">
            <div className="auto-kv-row">
              <span className="auto-kv-label">{t("automation:editor.inspector.inputLabel")}</span>
              <div className="auto-kv-val">
                <strong>{selectedStep.inputHint || t("automation:editor.autoWireDefault")}</strong>
                <span>{t("automation:editor.inspector.inputSub")}</span>
              </div>
            </div>
            <div className="auto-kv-row">
              <span className="auto-kv-label">{t("automation:editor.inspector.harnessLabel")}</span>
              <div className="auto-kv-val">
                <strong>
                  {t("automation:editor.inspector.harnessValue", { provider: activeProviderLabel })}
                </strong>
                <span>{t("automation:editor.inspector.harnessSub")}</span>
              </div>
            </div>
          </div>
        </>
      ) : selectedStep.kind === "parallel" ? (
        <>
          <div className="auto-inspector-section">
            <div className="auto-section-inline-head">
              <span className="auto-field-label">
                {t("automation:editor.inspector.parallelLanesLabel")}
              </span>
              <button
                type="button"
                className="auto-accent-link"
                onClick={handleAddParallelLane}
              >
                {t("automation:editor.inspector.addParallelLane")}
              </button>
            </div>

            <div className="auto-routes-editor">
              {(selectedStep.parallelBranches || []).map((lane, idx) => (
                <div
                  key={lane.id}
                  className={`auto-route-block ${idx > 0 ? "has-divider" : ""}`}
                >
                  <div className="auto-route-head">
                    <span className="apps-status-dot is-ok" aria-hidden="true" />
                    <input
                      type="text"
                      className="auto-route-label-input"
                      value={lane.label}
                      onChange={(e) => handleUpdateParallelLaneLabel(lane.id, e.target.value)}
                    />
                  </div>
                  <p className="auto-route-target-hint">
                    {lane.steps[0]?.title || t("automation:editor.inspector.routeEmptyTarget")}
                  </p>
                </div>
              ))}
            </div>
            <p className="auto-inspector-hint">
              {t("automation:editor.inspector.parallelLaneHint")}
            </p>
          </div>

          <div className="auto-inspector-divider" />

          <div className="auto-kv-list">
            <div className="auto-kv-row">
              <span className="auto-kv-label">{t("automation:editor.inspector.inputLabel")}</span>
              <div className="auto-kv-val">
                <strong>{selectedStep.inputHint || t("automation:editor.autoWireDefault")}</strong>
                <span>{t("automation:editor.inspector.inputSub")}</span>
              </div>
            </div>
          </div>
        </>
      ) : (
        <>
          {selectedStep.kind === "tool" ? (
            <div className="auto-inspector-section">
              <span className="auto-field-label">
                {t("automation:editor.inspector.toolSourceLabel")}
              </span>
              <input
                type="text"
                className="auto-soft-input"
                value={selectedStep.toolSource || ""}
                onChange={(e) =>
                  updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                    ...st,
                    toolSource: e.target.value,
                    subtitle: e.target.value || st.subtitle,
                  }))
                }
              />
            </div>
          ) : selectedStep.kind === "workflow" ? (
            <div className="auto-inspector-section">
              <span className="auto-field-label">
                {t("automation:editor.inspector.subWorkflowLabel")}
              </span>
              <select
                className="auto-inspector-select"
                value={selectedStep.targetWorkflowId || ""}
                onChange={(e) => {
                  const chosen = sameSpaceSubWorkflows.find((w) => w.id === e.target.value);
                  updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                    ...st,
                    targetWorkflowId: e.target.value || undefined,
                    subtitle: chosen ? chosen.name : st.subtitle,
                  }));
                }}
              >
                <option value="">{t("automation:editor.inspector.subWorkflowPlaceholder")}</option>
                {sameSpaceSubWorkflows.map((w) => (
                  <option key={w.id} value={w.id}>
                    {w.name}
                  </option>
                ))}
              </select>
            </div>
          ) : selectedStep.kind === "task" ? (
            <>
              <div className="auto-inspector-section">
                <span className="auto-field-label">
                  {t("automation:editor.inspector.taskDelegateLabel")}
                </span>
                <select
                  className="auto-inspector-select"
                  value={selectedStep.delegateAgentId || ""}
                  onChange={(e) =>
                    updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                      ...st,
                      delegateAgentId: e.target.value || undefined,
                    }))
                  }
                >
                  <option value="">{t("automation:editor.inspector.taskDelegateAuto")}</option>
                  {agents.map((ag) => (
                    <option key={ag.id} value={ag.id}>
                      {ag.name}
                    </option>
                  ))}
                </select>
              </div>
              <div className="auto-inspector-section">
                <span className="auto-field-label">
                  {t("automation:editor.inspector.taskCreationModeLabel")}
                </span>
                <div className="auto-segmented">
                  <button
                    type="button"
                    className={`auto-seg-btn ${
                      (selectedStep.delegateCreationMode || "auto") === "auto" ? "active" : ""
                    }`}
                    onClick={() =>
                      updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                        ...st,
                        delegateCreationMode: "auto",
                      }))
                    }
                  >
                    {t("automation:editor.inspector.taskCreationModeAuto")}
                  </button>
                  <button
                    type="button"
                    className={`auto-seg-btn ${
                      selectedStep.delegateCreationMode === "ask_at_runtime" ? "active" : ""
                    }`}
                    onClick={() =>
                      updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                        ...st,
                        delegateCreationMode: "ask_at_runtime",
                      }))
                    }
                  >
                    {t("automation:editor.inspector.taskCreationModeAsk")}
                  </button>
                </div>
                <p className="auto-inspector-hint">
                  {t("automation:editor.inspector.taskCreationModeHint")}
                </p>
              </div>
              <div className="auto-inspector-section">
                <span className="auto-field-label">
                  {t("automation:editor.inspector.promptLabel")}
                </span>
                <textarea
                  className="auto-soft-textarea"
                  rows={3}
                  value={selectedStep.prompt || selectedStep.subtitle || ""}
                  onChange={(e) =>
                    updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                      ...st,
                      prompt: e.target.value,
                    }))
                  }
                />
              </div>
            </>
          ) : (
            <div className="auto-inspector-section">
              <span className="auto-field-label">
                {selectedStep.kind === "human_confirm"
                  ? t("automation:editor.inspector.confirmSummaryLabel")
                  : t("automation:editor.inspector.promptLabel")}
              </span>
              <textarea
                className="auto-soft-textarea"
                rows={3}
                value={selectedStep.prompt || selectedStep.subtitle || ""}
                onChange={(e) =>
                  updateWorkflowStep(workflow.id, selectedStep.id, (st) => ({
                    ...st,
                    prompt: e.target.value,
                  }))
                }
              />
            </div>
          )}

          <div className="auto-inspector-divider" />

          <div className="auto-kv-list">
            {selectedStep.kind === "dynamic_agent" && (
              <div className="auto-kv-row">
                <span className="auto-kv-label">{t("automation:editor.inspector.roleLabel")}</span>
                <div className="auto-kv-val">
                  <strong>{selectedStep.agentRole || "动态执行专家"}</strong>
                  <span>
                    {t("automation:editor.inspector.roleSub", {
                      skills: (selectedStep.attachedSkills || ["通用规范"]).join("、"),
                    })}
                  </span>
                </div>
              </div>
            )}

            <div className="auto-kv-row">
              <span className="auto-kv-label">{t("automation:editor.inspector.inputLabel")}</span>
              <div className="auto-kv-val">
                <strong>{selectedStep.inputHint || t("automation:editor.autoWireDefault")}</strong>
                <span>{t("automation:editor.inspector.inputSub")}</span>
              </div>
            </div>

            <div className="auto-kv-row">
              <span className="auto-kv-label">
                {t("automation:editor.inspector.harnessLabel")}
              </span>
              <div className="auto-kv-val">
                <select
                  className="auto-inspector-select"
                  value={effectiveHarnessSelectValue}
                  aria-label={t("automation:editor.inspector.harnessLabel")}
                  onChange={(e) => handleHarnessChange(e.target.value)}
                >
                  <option value="follow_global">
                    {t("automation:editor.inspector.harnessValue", {
                      provider: globalProviderLabel,
                    })}
                  </option>
                  {providers.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.label}
                      {p.available ? "" : ` (${t("automation:editor.inspector.harnessUnavailable")})`}
                    </option>
                  ))}
                </select>
                <span>{t("automation:editor.inspector.harnessSub")}</span>
              </div>
            </div>

            <div className="auto-kv-row">
              <span className="auto-kv-label">
                {t("automation:editor.inspector.recoveryPolicyLabel")}
              </span>
              <div className="auto-kv-val">
                <select
                  className="auto-inspector-select"
                  value={effectiveRecoveryPolicy}
                  aria-label={t("automation:editor.inspector.recoveryPolicyLabel")}
                  onChange={(e) =>
                    handleRecoveryPolicyChange(e.target.value as WorkflowRecoveryPolicy)
                  }
                >
                  <option value="inherit">
                    {t("automation:editor.inspector.recoveryPolicyInherit")}
                  </option>
                  <option value="smart_auto">
                    {t("automation:editor.inspector.recoveryPolicyAuto")}
                  </option>
                  <option value="manual">
                    {t("automation:editor.inspector.recoveryPolicyManual")}
                  </option>
                </select>
                <span>{t("automation:editor.inspector.recoveryPolicySub")}</span>
              </div>
            </div>
          </div>

          <div className="auto-inspector-divider" />

          <div className="auto-toggle-list">
            <div className="auto-toggle-row">
              <div>
                <strong>
                  {workflow.scheduleSummary
                    ? t("automation:editor.inspector.scheduleToggleTitle", {
                        summary: workflow.scheduleSummary,
                      })
                    : t("automation:editor.inspector.scheduleToggleFallback")}
                </strong>
                <span>{t("automation:editor.inspector.scheduleToggleSub")}</span>
              </div>
              <ToggleSwitch
                checked={workflow.scheduleEnabled}
                ariaLabel={t("automation:editor.inspector.scheduleToggleFallback")}
                onChange={(next) =>
                  updateWorkflow(workflow.id, (wf) => ({
                    ...wf,
                    scheduleEnabled: next,
                    scheduleSummary: next ? wf.scheduleSummary || "每周五 17:00" : wf.scheduleSummary,
                  }))
                }
              />
            </div>

            <div className="auto-toggle-row">
              <div>
                <strong>{t("automation:editor.inspector.chatCallableTitle")}</strong>
                <span>{t("automation:editor.inspector.chatCallableSub")}</span>
              </div>
              <ToggleSwitch
                checked={workflow.chatCallable}
                ariaLabel={t("automation:editor.inspector.chatCallableTitle")}
                onChange={(next) =>
                  updateWorkflow(workflow.id, (wf) => ({ ...wf, chatCallable: next }))
                }
              />
            </div>
          </div>
        </>
      )}

      {canDeleteSelected && (
        <div className="auto-inspector-danger-foot">
          <button
            type="button"
            className="apps-link-btn is-danger"
            onClick={() => {
              removeWorkflowStep(workflow.id, selectedStep.id);
              onDeletedStep();
            }}
          >
            {t("automation:editor.inspector.deleteStep")}
          </button>
        </div>
      )}
    </aside>
  );
};
