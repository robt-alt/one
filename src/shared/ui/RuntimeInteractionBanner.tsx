import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ApprovalCategory,
  ApprovalDecision,
  RuntimeInteractionRequest,
} from "@/shared/types/domain";

interface RuntimeInteractionBannerProps {
  items: RuntimeInteractionRequest[];
  variant?: "workbench" | "chat";
}

function categoryLabelKey(category: ApprovalCategory): string {
  switch (category) {
    case "command":
      return "common:interaction.catCommand";
    case "file_change":
      return "common:interaction.catFileChange";
    case "permissions":
      return "common:interaction.catPermissions";
    case "mcp":
      return "common:interaction.catMcp";
    default:
      return "common:interaction.catOther";
  }
}

function normalizeCompactText(raw: string): string {
  return raw.replace(/\s+/g, " ").trim();
}

function resolveCardHeading(req: RuntimeInteractionRequest): {
  title: string;
  summary: string;
} {
  const rawTitle = (req.title || "").trim();
  const rawSummary = (req.summary || "").trim();
  const rawCmd = (req.command || "").trim();

  if (req.kind !== "user_input" && rawCmd) {
    const compactTitle = normalizeCompactText(rawTitle).replace(/(?:\.{3}|…)$/, "").trim();
    const compactCmd = normalizeCompactText(rawCmd);
    const titleDuplicatesCommand =
      Boolean(compactTitle) &&
      (compactTitle === compactCmd ||
        compactCmd.startsWith(compactTitle) ||
        compactTitle.startsWith(compactCmd) ||
        (compactTitle.length > 32 && compactCmd.slice(0, 32) === compactTitle.slice(0, 32)));
    if (titleDuplicatesCommand) {
      return { title: rawSummary, summary: "" };
    }
  }

  const showSummary = Boolean(rawSummary) && rawSummary !== rawTitle;
  return { title: rawTitle, summary: showSummary ? rawSummary : "" };
}

interface RuntimeInteractionCardProps {
  req: RuntimeInteractionRequest;
}

const RuntimeInteractionCard: React.FC<RuntimeInteractionCardProps> = ({ req }) => {
  const { t } = useTranslation("common");
  const respondRuntimeInteraction = useAppStore((s) => s.respondRuntimeInteraction);

  const [submitting, setSubmitting] = useState(false);
  const [selectedByQ, setSelectedByQ] = useState<Record<string, string[]>>({});
  const [otherByQ, setOtherByQ] = useState<Record<string, string>>({});

  const isUserInput = req.kind === "user_input";

  const handleApproval = async (decision: ApprovalDecision) => {
    if (submitting) return;
    setSubmitting(true);
    try {
      await respondRuntimeInteraction(req.request_id, {
        decision,
        answers: {},
        note: "",
      });
    } finally {
      setSubmitting(false);
    }
  };

  const toggleOption = (qId: string, label: string, multiSelect: boolean) => {
    setSelectedByQ((prev) => {
      const cur = prev[qId] || [];
      if (multiSelect) {
        if (cur.includes(label)) {
          return { ...prev, [qId]: cur.filter((x) => x !== label) };
        }
        return { ...prev, [qId]: [...cur, label] };
      }
      if (cur.includes(label)) {
        return { ...prev, [qId]: [] };
      }
      return { ...prev, [qId]: [label] };
    });
  };

  const collectAnswers = (): Record<string, string[]> => {
    const out: Record<string, string[]> = {};
    for (const q of req.questions) {
      const chosen = selectedByQ[q.id] || [];
      const custom = (otherByQ[q.id] || "").trim();
      const merged: string[] = [];
      for (const v of chosen) {
        if (v.trim()) merged.push(v.trim());
      }
      if (custom && !merged.includes(custom)) {
        merged.push(custom);
      }
      if (merged.length > 0) {
        out[q.id] = merged;
      }
    }
    return out;
  };

  const allQuestionsAnswered =
    req.questions.length === 0 ||
    req.questions.every((q) => {
      if (q.required === false) return true;
      const chosen = selectedByQ[q.id] || [];
      const custom = (otherByQ[q.id] || "").trim();
      return chosen.length > 0 || custom.length > 0;
    });

  const handleSubmitInput = async () => {
    if (submitting || !allQuestionsAnswered) return;
    setSubmitting(true);
    try {
      await respondRuntimeInteraction(req.request_id, {
        decision: "allow_once",
        answers: collectAnswers(),
        note: "",
      });
    } finally {
      setSubmitting(false);
    }
  };

  const visibleFiles = req.file_paths.slice(0, 6);
  const hiddenFileCount = Math.max(0, req.file_paths.length - visibleFiles.length);
  const { title: displayTitle, summary: displaySummary } = resolveCardHeading(req);

  return (
    <div className={`rti-card ${isUserInput ? "is-user-input" : "is-approval"}`}>
      <div className="rti-head">
        <div className="rti-head-left">
          <span className={`rti-kind-pill ${isUserInput ? "is-input" : "is-approval"}`}>
            <span className="rti-pulse-dot" aria-hidden="true" />
            {isUserInput
              ? t("interaction.badgeUserInput")
              : String(t(categoryLabelKey(req.category) as never))}
          </span>
          {(req.agent_name || req.provider_id) && (
            <span className="rti-agent-meta">
              {req.agent_name || req.provider_id}
              {req.agent_name && req.provider_id ? ` · ${req.provider_id}` : ""}
            </span>
          )}
        </div>
      </div>

      <div className="rti-body">
        {displayTitle && (
          <div className="rti-title" title={displayTitle}>
            {displayTitle}
          </div>
        )}
        {displaySummary && <div className="rti-summary">{displaySummary}</div>}

        {!isUserInput && req.command.trim().length > 0 && (
          <pre className="rti-cmd-block">$ {req.command}</pre>
        )}

        {!isUserInput && visibleFiles.length > 0 && (
          <div className="rti-files">
            {visibleFiles.map((fp) => (
              <span key={fp} className="rti-file-chip" title={fp}>
                {fp}
              </span>
            ))}
            {hiddenFileCount > 0 && (
              <span className="rti-file-more">
                {t("interaction.moreFiles", { count: hiddenFileCount })}
              </span>
            )}
          </div>
        )}

        {!isUserInput && req.diff_preview.trim().length > 0 && (
          <pre className="rti-diff-pre">{req.diff_preview}</pre>
        )}

        {isUserInput && req.questions.length > 0 && (
          <div className="rti-questions">
            {req.questions.map((q) => {
              const selected = selectedByQ[q.id] || [];
              const customVal = otherByQ[q.id] || "";
              const showTextInput = q.options.length === 0 || Boolean(q.allow_other);
              return (
                <div key={q.id} className="rti-question">
                  <div className="rti-question-head">
                    {q.header && <span className="rti-question-tag">{q.header}</span>}
                    <span className="rti-question-text">{q.question}</span>
                  </div>
                  {q.options.length > 0 && (
                    <div className="rti-options">
                      {q.options.map((opt) => {
                        const active = selected.includes(opt.label);
                        return (
                          <button
                            key={opt.label}
                            type="button"
                            className={`rti-opt-btn ${active ? "is-selected" : ""}`}
                            disabled={submitting}
                            onClick={() => toggleOption(q.id, opt.label, Boolean(q.multi_select))}
                          >
                            <span className="rti-opt-label">{opt.label}</span>
                            {opt.description && (
                              <span className="rti-opt-desc">{opt.description}</span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}
                  {showTextInput && (
                    <input
                      type={q.is_secret ? "password" : "text"}
                      className="rti-text-input"
                      disabled={submitting}
                      value={customVal}
                      placeholder={
                        q.options.length > 0
                          ? t("interaction.otherPlaceholder")
                          : t("interaction.inputPlaceholder")
                      }
                      onChange={(e) =>
                        setOtherByQ((prev) => ({ ...prev, [q.id]: e.target.value }))
                      }
                      onKeyDown={(e) => {
                        if (
                          e.key === "Enter" &&
                          !e.nativeEvent.isComposing &&
                          req.questions.length === 1 &&
                          allQuestionsAnswered
                        ) {
                          e.preventDefault();
                          void handleSubmitInput();
                        }
                      }}
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      <div className="rti-actions">
        {isUserInput ? (
          <>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={submitting || !allQuestionsAnswered}
              onClick={() => void handleSubmitInput()}
            >
              {t("interaction.submit")}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={submitting}
              onClick={() => void handleApproval("deny")}
            >
              {t("interaction.skip")}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={submitting}
              onClick={() => void handleApproval("allow_once")}
            >
              {t("interaction.allowOnce")}
            </button>
            {req.allow_session_option && (
              <button
                type="button"
                className="btn btn-sm rti-session-btn"
                disabled={submitting}
                onClick={() => void handleApproval("allow_session")}
              >
                {t("interaction.allowSession")}
              </button>
            )}
            <button
              type="button"
              className="btn btn-sm rti-deny-btn"
              disabled={submitting}
              onClick={() => void handleApproval("deny")}
            >
              {t("interaction.deny")}
            </button>
          </>
        )}
      </div>
    </div>
  );
};

/**
 * Provider-agnostic inline approval & user-input prompt stack rendered directly inside
 * the Workbench execution inspector or above the Chat composer whenever a bidirectional
 * CLI harness (Codex `app-server`, ACP, etc.) pauses for human confirmation.
 */
export const RuntimeInteractionBanner: React.FC<RuntimeInteractionBannerProps> = ({
  items,
  variant = "workbench",
}) => {
  if (!items || items.length === 0) return null;
  return (
    <div
      className={`rti-stack is-${variant}`}
      role="region"
      aria-live="polite"
    >
      {items.map((req) => (
        <RuntimeInteractionCard key={req.request_id} req={req} />
      ))}
    </div>
  );
};
