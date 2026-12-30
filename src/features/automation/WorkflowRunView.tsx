import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { WorkflowRun, WorkflowRunConfirmAction } from "@/shared/types/domain";
import { ArrowLeftIcon, CheckIcon } from "@/shared/ui/Icons";

interface WorkflowRunViewProps {
  run: WorkflowRun;
}

/**
 * 08-C · Immersive Run Detail & "我来确认" Review Sheet:
 * - Narrow 232px left step progress rail (matched branch + skipped branch note)
 * - Centered 780px Notion-style white editorial sheet with inline editable title/body
 * - Flat borderless multi-action checklist (external Feishu defaults unchecked)
 */
export const WorkflowRunView: React.FC<WorkflowRunViewProps> = ({ run }) => {
  const { t } = useTranslation(["automation", "common"]);
  const closeWorkflowRun = useAppStore((s) => s.closeWorkflowRun);
  const openWorkflowEditor = useAppStore((s) => s.openWorkflowEditor);
  const submitRunConfirmation = useAppStore((s) => s.submitRunConfirmation);
  const returnRunForRevision = useAppStore((s) => s.returnRunForRevision);
  const resumeInterruptedRun = useAppStore((s) => s.resumeInterruptedRun);
  const cancelWorkflowRun = useAppStore((s) => s.cancelWorkflowRun);
  const toast = useAppStore((s) => s.toast);

  const [draftTitle, setDraftTitle] = useState(run.confirmPayload?.draftTitle || "");
  const [draftBody, setDraftBody] = useState(run.confirmPayload?.draftBody || "");
  const [actions, setActions] = useState<WorkflowRunConfirmAction[]>(
    run.confirmPayload?.actions || []
  );

  useEffect(() => {
    setDraftTitle(run.confirmPayload?.draftTitle || "");
    setDraftBody(run.confirmPayload?.draftBody || "");
    setActions(run.confirmPayload?.actions || []);
  }, [run.id, run.confirmPayload]);

  const selectedCount = actions.filter((a) => a.checked).length;

  const statusTone =
    run.status === "awaiting_confirm" || run.status === "interrupted"
      ? "is-amber"
      : run.status === "completed"
        ? "is-green"
        : "is-muted";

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
            onClick={() => openWorkflowEditor(run.workflowId, "partial_run")}
          >
            {t("automation:run.rerunPartial")}
          </button>
          {(run.status === "awaiting_confirm" || run.status === "running") && (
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
                    {st.status === "awaiting_confirm" && <span className="auto-run-inner-dot" />}
                  </span>
                  <span className="auto-run-step-title">{st.title}</span>
                  {st.meta && (
                    <span
                      className={`auto-run-step-meta ${
                        st.status === "awaiting_confirm" ||
                        st.status === "branch_matched" ||
                        st.status === "interrupted"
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

          <div className="auto-run-rail-foot">{t("automation:run.persistFooter")}</div>
        </aside>

        {/* Centered Notion-style white editorial review canvas */}
        <div className="auto-run-stage">
          {run.status === "awaiting_confirm" && run.confirmPayload ? (
            <article className="auto-confirm-sheet">
              <div className="auto-confirm-sheet-body">
                <div className="auto-confirm-eyebrow-row">
                  <span className="auto-confirm-eyebrow">{run.confirmPayload.eyebrow}</span>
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
                <p className="auto-confirm-source-note">{run.confirmPayload.sourceNote}</p>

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
                                item.id === act.id
                                  ? { ...item, checked: e.target.checked }
                                  : item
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
                    onClick={() => returnRunForRevision(run.id)}
                  >
                    {t("automation:run.returnBtn")}
                  </button>
                  <button
                    type="button"
                    className="auto-ghost-link"
                    onClick={() => {
                      toast(t("automation:toasts.deferredConfirm"));
                      closeWorkflowRun();
                    }}
                  >
                    {t("automation:run.deferBtn")}
                  </button>
                </div>

                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() =>
                    submitRunConfirmation(run.id, {
                      draftTitle,
                      draftBody,
                      actions,
                    })
                  }
                >
                  {t("automation:run.confirmContinueBtn")}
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
                <button type="button" className="btn" onClick={closeWorkflowRun}>
                  {t("automation:run.backToWorkflow")}
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => resumeInterruptedRun(run.id)}
                >
                  {t("automation:run.resumeNowBtn")}
                </button>
              </footer>
            </article>
          ) : (
            <article className="auto-confirm-sheet is-compact">
              <div className="auto-confirm-sheet-body">
                <span className="auto-confirm-eyebrow is-ok">
                  {t(`automation:run.status.${run.status}` as never)}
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
          )}
        </div>
      </div>
    </div>
  );
};
