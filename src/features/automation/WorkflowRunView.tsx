import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  WorkflowRun,
  WorkflowRunConfirmAction,
  WorkflowRunWaitView,
} from "@/shared/types/domain";
import { ArrowLeftIcon, CheckIcon } from "@/shared/ui/Icons";

interface WorkflowRunViewProps {
  run: WorkflowRun;
}

interface ApprovalCardEditorProps {
  run: WorkflowRun;
  wait?: WorkflowRunWaitView;
  fallbackTitle?: string;
  fallbackBody?: string;
  fallbackEyebrow?: string;
  fallbackSourceNote?: string;
  fallbackActions?: WorkflowRunConfirmAction[];
  onSubmit: (payload: {
    waitId?: string;
    materialSetId?: string;
    expectedRevision?: number;
    draftTitle: string;
    draftBody: string;
    actions: WorkflowRunConfirmAction[];
  }) => void;
  onRework: (opts: {
    waitId?: string;
    materialSetId?: string;
    expectedRevision?: number;
    feedback?: string;
  }) => void;
  onDefer: () => void;
}

const ApprovalCardEditor: React.FC<ApprovalCardEditorProps> = ({
  run,
  wait,
  fallbackTitle,
  fallbackBody,
  fallbackEyebrow,
  fallbackSourceNote,
  fallbackActions,
  onSubmit,
  onRework,
  onDefer,
}) => {
  const { t } = useTranslation(["automation", "common"]);
  const payload = wait?.confirmPayload;
  const initTitle = payload?.draftTitle ?? fallbackTitle ?? "";
  const initBody = payload?.draftBody ?? fallbackBody ?? "";
  const initActions = payload?.actions ?? fallbackActions ?? [];
  const eyebrow = payload?.eyebrow ?? fallbackEyebrow ?? t("automation:run.status.awaiting_confirm");
  const sourceNote = payload?.sourceNote ?? fallbackSourceNote ?? "";

  const [draftTitle, setDraftTitle] = useState(initTitle);
  const [draftBody, setDraftBody] = useState(initBody);
  const [actions, setActions] = useState<WorkflowRunConfirmAction[]>(initActions);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    setDraftTitle(initTitle);
    setDraftBody(initBody);
    setActions(initActions);
    setSubmitting(false);
  }, [run.id, wait?.waitId, wait?.materialSetId, initTitle, initBody]);

  const selectedCount = actions.filter((a) => a.checked).length;

  return (
    <article className="auto-confirm-sheet">
      <div className="auto-confirm-sheet-body">
        <div className="auto-confirm-eyebrow-row">
          <span className="auto-confirm-eyebrow">{eyebrow}</span>
          <span className="auto-confirm-edit-hint">
            {t("automation:run.editableHint")}
          </span>
        </div>

        <input
          type="text"
          className="auto-confirm-title-input"
          value={draftTitle}
          onChange={(e) => setDraftTitle(e.target.value)}
        />
        {sourceNote && <p className="auto-confirm-source-note">{sourceNote}</p>}

        <div className="auto-sheet-divider" />

        <textarea
          className="auto-confirm-body-editor"
          rows={8}
          value={draftBody}
          onChange={(e) => setDraftBody(e.target.value)}
        />

        <div className="auto-sheet-divider" />

        <div className="auto-confirm-actions-head">
          <strong>{t("automation:run.actionsTitle")}</strong>
          <span>{t("automation:run.selectedCount", { count: selectedCount })}</span>
        </div>

        <div className="auto-confirm-checklist">
          {actions.map((act) => (
            <label key={act.id} className="auto-check-row">
              <span className={`auto-checkbox ${act.checked ? "is-checked" : ""}`}>
                <input
                  type="checkbox"
                  checked={act.checked}
                  onChange={(e) =>
                    setActions((prev) =>
                      prev.map((item) =>
                        item.id === act.id ? { ...item, checked: e.target.checked } : item
                      )
                    )
                  }
                />
                {act.checked && <CheckIcon size={10} />}
              </span>
              <span className={`auto-check-label ${act.checked ? "is-checked" : ""}`}>
                {act.label}
              </span>
              <span className={`auto-check-hint ${act.external ? "is-warn" : ""}`}>
                {act.hint}
              </span>
            </label>
          ))}
        </div>
      </div>

      <footer className="auto-confirm-sheet-foot">
        <div className="auto-confirm-foot-left">
          <button
            type="button"
            className="btn"
            disabled={submitting}
            onClick={() => {
              setSubmitting(true);
              onRework({
                waitId: wait?.waitId,
                materialSetId: wait?.materialSetId,
                expectedRevision: run.revision,
                feedback: draftBody,
              });
            }}
          >
            {t("automation:run.returnBtn")}
          </button>
          <button type="button" className="auto-ghost-link" onClick={onDefer}>
            {t("automation:run.deferBtn")}
          </button>
        </div>

        <button
          type="button"
          className="btn btn-primary"
          disabled={submitting}
          onClick={() => {
            setSubmitting(true);
            onSubmit({
              waitId: wait?.waitId,
              materialSetId: wait?.materialSetId,
              expectedRevision: run.revision,
              draftTitle,
              draftBody,
              actions,
            });
          }}
        >
          {t("automation:run.confirmContinueBtn")}
        </button>
      </footer>
    </article>
  );
};

/**
 * 08-C · Immersive Run Detail & Multi-Card "我来确认" Review Sheet (`Audit #2, #3`, `A85–A86`):
 * - Explicit rendering for all 9 engine/projected statuses (`queued`, `running`, `waiting`, `paused`,
 *   `awaiting_confirm`, `interrupted`, `completed`, `failed`, `cancelled`) — NEVER paints non-completed
 *   runs as completed!
 * - Renders ALL open parallel approval cards (`run.waits`) with isolated `waitId` / `materialSetId`.
 */
export const WorkflowRunView: React.FC<WorkflowRunViewProps> = ({ run }) => {
  const { t } = useTranslation(["automation", "common"]);
  const closeWorkflowRun = useAppStore((s) => s.closeWorkflowRun);
  const openWorkflowEditor = useAppStore((s) => s.openWorkflowEditor);
  const submitRunConfirmation = useAppStore((s) => s.submitRunConfirmation);
  const returnRunForRevision = useAppStore((s) => s.returnRunForRevision);
  const resumeInterruptedRun = useAppStore((s) => s.resumeInterruptedRun);
  const discardInterruptedRun = useAppStore((s) => s.discardInterruptedRun);
  const cancelWorkflowRun = useAppStore((s) => s.cancelWorkflowRun);
  const refreshWorkflowRun = useAppStore((s) => s.refreshWorkflowRun);
  const toast = useAppStore((s) => s.toast);

  const openApprovalWaits = useMemo(
    () => (run.waits || []).filter((w) => Boolean(w.confirmPayload)),
    [run.waits]
  );

  const canCancel =
    run.status === "queued" ||
    run.status === "running" ||
    run.status === "waiting" ||
    run.status === "paused" ||
    run.status === "awaiting_confirm";

  const statusTone =
    run.status === "awaiting_confirm" ||
    run.status === "interrupted" ||
    run.status === "waiting" ||
    run.status === "paused"
      ? "is-amber"
      : run.status === "completed"
        ? "is-green"
        : run.status === "failed"
          ? "is-danger"
          : "is-muted";

  const failedStepReasons = useMemo(
    () =>
      run.steps
        .filter((st) => st.failureReason)
        .map((st) => `${st.title}：${st.failureReason}`),
    [run.steps]
  );

  return (
    <div className="auto-editor-shell one-view-enter">
      <header className="auto-focus-topbar" data-tauri-drag-region>
        <div className="auto-focus-breadcrumb">
          <button type="button" className="auto-back-btn" onClick={closeWorkflowRun}>
            <ArrowLeftIcon size={14} />
            <span>{run.workflowName}</span>
          </button>
          <span className="apps-mkt-crumb-sep">/</span>
          <strong className="auto-focus-title">
            {t("automation:run.runTitle", { num: run.runNumber })}
          </strong>
          <span className={`auto-run-status-pill ${statusTone}`}>
            {t(`automation:run.status.${run.status}` as never)}
          </span>
          {run.isPartialTest && (
            <span className="auto-pill-accent">{t("automation:runs.partialBadge")}</span>
          )}
        </div>

        <div className="auto-focus-actions">
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void refreshWorkflowRun(run.id)}
          >
            {t("automation:run.refreshBtn")}
          </button>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => openWorkflowEditor(run.workflowId, "partial_run")}
          >
            {t("automation:run.rerunPartial")}
          </button>
          {canCancel && (
            <button
              type="button"
              className="auto-ghost-link"
              onClick={() => cancelWorkflowRun(run.id)}
            >
              {t("automation:run.stopRun")}
            </button>
          )}
        </div>
      </header>

      <div className="auto-run-body">
        {/* Narrow 232px quiet step progress rail */}
        <aside className="auto-run-rail">
          <div className="auto-run-rail-head">{t("automation:run.progressTitle")}</div>

          <ol className="auto-run-timeline">
            {run.steps.map((st, idx) => {
              const isLast = idx === run.steps.length - 1;
              return (
                <li
                  key={st.stepId}
                  className={`auto-run-step-item is-${st.status} ${isLast ? "is-last" : ""}`}
                >
                  <span className={`auto-run-node-dot is-${st.status}`} aria-hidden="true">
                    {(st.status === "done" || st.status === "branch_matched") && (
                      <CheckIcon size={9.5} />
                    )}
                    {(st.status === "awaiting_confirm" || st.status === "running") && (
                      <span className="auto-run-inner-dot" />
                    )}
                  </span>
                  <span className="auto-run-step-title" title={st.failureReason || st.selectedRouteLabel || st.title}>
                    {st.title}
                  </span>
                  {st.meta && (
                    <span
                      className={`auto-run-step-meta ${
                        st.status === "awaiting_confirm" ||
                        st.status === "branch_matched" ||
                        st.status === "interrupted" ||
                        st.status === "failed"
                          ? "is-warn"
                          : ""
                      }`}
                    >
                      {st.meta}
                    </span>
                  )}
                </li>
              );
            })}
          </ol>

          {run.skippedBranchNote && (
            <div className="auto-run-skipped-note">{run.skippedBranchNote}</div>
          )}

          <div className="auto-run-rail-foot">
            {t("automation:run.persistFooter")}
            {typeof run.definitionVersion === "number" && run.definitionVersion > 0
              ? ` · v${run.definitionVersion}`
              : ""}
            {typeof run.revision === "number" && run.revision > 0 ? ` · rev ${run.revision}` : ""}
          </div>
        </aside>

        {/* Centered Notion-style white editorial review canvas */}
        <div className="auto-run-stage">
          {run.status === "awaiting_confirm" && openApprovalWaits.length > 0 ? (
            <div className="auto-confirm-stack">
              {openApprovalWaits.map((w) => (
                <ApprovalCardEditor
                  key={w.waitId}
                  run={run}
                  wait={w}
                  onSubmit={(payload) => submitRunConfirmation(run.id, payload)}
                  onRework={(opts) => returnRunForRevision(run.id, opts)}
                  onDefer={() => {
                    toast(t("automation:toasts.deferredConfirm"));
                    closeWorkflowRun();
                  }}
                />
              ))}
            </div>
          ) : run.status === "awaiting_confirm" && run.confirmPayload ? (
            <ApprovalCardEditor
              run={run}
              fallbackEyebrow={run.confirmPayload.eyebrow}
              fallbackSourceNote={run.confirmPayload.sourceNote}
              fallbackTitle={run.confirmPayload.draftTitle}
              fallbackBody={run.confirmPayload.draftBody}
              fallbackActions={run.confirmPayload.actions}
              onSubmit={(payload) => submitRunConfirmation(run.id, payload)}
              onRework={(opts) => returnRunForRevision(run.id, opts)}
              onDefer={() => {
                toast(t("automation:toasts.deferredConfirm"));
                closeWorkflowRun();
              }}
            />
          ) : run.status === "awaiting_confirm" ? (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow">
                  {t("automation:run.status.awaiting_confirm")}
                </span>
                <h2 className="auto-sheet-heading">{t("automation:run.confirmLoadingTitle")}</h2>
                <p className="auto-sheet-desc">{t("automation:run.confirmLoadingHint")}</p>
              </div>
              <footer className="auto-confirm-sheet-foot">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => void refreshWorkflowRun(run.id)}
                >
                  {t("automation:run.refreshBtn")}
                </button>
              </footer>
            </article>
          ) : run.status === "interrupted" ? (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow">
                  {t("automation:run.status.interrupted")}
                </span>
                <h2 className="auto-sheet-heading">{t("automation:run.interruptedTitle")}</h2>
                <p className="auto-sheet-desc">
                  {run.interruptedSummary || t("automation:run.interruptedHint")}
                </p>
              </div>
              <footer className="auto-confirm-sheet-foot">
                <div className="auto-confirm-foot-left">
                  <button
                    type="button"
                    className="btn"
                    onClick={() => discardInterruptedRun(run.id)}
                  >
                    {t("automation:overview.recoveryDiscard")}
                  </button>
                  <button type="button" className="auto-ghost-link" onClick={closeWorkflowRun}>
                    {t("automation:run.backToWorkflow")}
                  </button>
                </div>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => resumeInterruptedRun(run.id)}
                >
                  {t("automation:run.resumeNowBtn")}
                </button>
              </footer>
            </article>
          ) : run.status === "completed" ? (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow is-ok">
                  {t("automation:run.status.completed")}
                </span>
                <h2 className="auto-sheet-heading">
                  {run.confirmPayload?.draftTitle || t("automation:run.completedTitle")}
                </h2>
                <p className="auto-sheet-desc">{t("automation:run.completedHint")}</p>
                {run.confirmPayload?.draftBody && (
                  <pre className="auto-completed-preview">{run.confirmPayload.draftBody}</pre>
                )}
              </div>
              <footer className="auto-confirm-sheet-foot">
                <button
                  type="button"
                  className="btn"
                  onClick={() => openWorkflowEditor(run.workflowId)}
                >
                  {t("automation:run.backToWorkflow")}
                </button>
              </footer>
            </article>
          ) : run.status === "failed" ? (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow">
                  {t("automation:run.status.failed")}
                </span>
                <h2 className="auto-sheet-heading">{t("automation:run.failedTitle")}</h2>
                <p className="auto-sheet-desc">{t("automation:run.failedHint")}</p>
                {failedStepReasons.length > 0 && (
                  <pre className="auto-completed-preview">{failedStepReasons.join("\n")}</pre>
                )}
              </div>
              <footer className="auto-confirm-sheet-foot">
                <button
                  type="button"
                  className="btn"
                  onClick={() => openWorkflowEditor(run.workflowId, "partial_run")}
                >
                  {t("automation:run.rerunPartial")}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => openWorkflowEditor(run.workflowId)}
                >
                  {t("automation:run.backToWorkflow")}
                </button>
              </footer>
            </article>
          ) : run.status === "cancelled" ? (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow">
                  {t("automation:run.status.cancelled")}
                </span>
                <h2 className="auto-sheet-heading">{t("automation:run.cancelledTitle")}</h2>
                <p className="auto-sheet-desc">{t("automation:run.cancelledHint")}</p>
              </div>
              <footer className="auto-confirm-sheet-foot">
                <button
                  type="button"
                  className="btn"
                  onClick={() => openWorkflowEditor(run.workflowId)}
                >
                  {t("automation:run.backToWorkflow")}
                </button>
              </footer>
            </article>
          ) : run.status === "paused" ? (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow">
                  {t("automation:run.status.paused")}
                </span>
                <h2 className="auto-sheet-heading">{t("automation:run.pausedTitle")}</h2>
                <p className="auto-sheet-desc">
                  {run.pauseSources && run.pauseSources.length > 0
                    ? `${t("automation:run.pausedHint")} (${run.pauseSources.join(", ")})`
                    : t("automation:run.pausedHint")}
                </p>
              </div>
              <footer className="auto-confirm-sheet-foot">
                <button
                  type="button"
                  className="btn"
                  onClick={() => void refreshWorkflowRun(run.id)}
                >
                  {t("automation:run.refreshBtn")}
                </button>
              </footer>
            </article>
          ) : (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow">
                  {t(`automation:run.status.${run.status}` as never)}
                </span>
                <h2 className="auto-sheet-heading">
                  {run.status === "waiting"
                    ? t("automation:run.waitingTitle")
                    : t("automation:run.runningTitle")}
                </h2>
                <p className="auto-sheet-desc">
                  {run.status === "waiting"
                    ? t("automation:run.waitingHint")
                    : t("automation:run.runningHint")}
                </p>
              </div>
              <footer className="auto-confirm-sheet-foot">
                <button
                  type="button"
                  className="btn"
                  onClick={() => void refreshWorkflowRun(run.id)}
                >
                  {t("automation:run.refreshBtn")}
                </button>
                <button
                  type="button"
                  className="auto-ghost-link"
                  onClick={() => cancelWorkflowRun(run.id)}
                >
                  {t("automation:run.stopRun")}
                </button>
              </footer>
            </article>
          )}
        </div>
      </div>
    </div>
  );
};
