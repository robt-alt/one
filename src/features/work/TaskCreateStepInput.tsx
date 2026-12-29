import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type {
  TaskDuePreset,
  TaskExecutionLead,
  TaskUrgencyLevel,
} from "@/features/work/taskProjection";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  Agent,
  ApprovalPolicy,
  IsolationMode,
  ProjectDoc,
  Workspace,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import {
  ChevronDownIcon,
  ClockIcon,
  FileTextIcon,
  FolderIcon,
  MoreHorizontalIcon,
  PlusIcon,
  ShieldCheckIcon,
} from "@/shared/ui/Icons";

interface TaskCreateStepInputProps {
  title: string;
  rawInput: string;
  workspaceId: string;
  workspaceName: string;
  duePreset: TaskDuePreset;
  urgencyLevel: TaskUrgencyLevel;
  executionLead: TaskExecutionLead;
  designatedAgentIds: string[];
  policy: ApprovalPolicy;
  isolation: IsolationMode;
  selectedDocIds: number[];
  workspaces: Workspace[];
  agents: Agent[];
  projectDocs: ProjectDoc[];
  onChangeTitle: (val: string) => void;
  onChangeRawInput: (val: string) => void;
  onChangeWorkspaceId: (wsId: string) => void;
  onChangeDuePreset: (preset: TaskDuePreset) => void;
  onChangeUrgencyLevel: (level: TaskUrgencyLevel) => void;
  onChangeExecutionLead: (lead: TaskExecutionLead) => void;
  onToggleDesignatedAgent: (agentId: string) => void;
  onChangePolicy: (policy: ApprovalPolicy) => void;
  onChangeIsolation: (mode: IsolationMode) => void;
  onToggleDocId: (docId: number) => void;
  onNext: () => void;
}

type OpenMenu =
  | null
  | "lead"
  | "people"
  | "project"
  | "due"
  | "urgency"
  | "policy"
  | "more";

const DUE_PRESETS: TaskDuePreset[] = ["none", "today", "tomorrow", "week"];
const URGENCY_LEVELS: TaskUrgencyLevel[] = ["normal", "urgent", "relaxed"];
const POLICIES: ApprovalPolicy[] = [
  "gate_start_and_deliver",
  "per_stage",
  "supervised",
  "sandbox_auto",
  "full_auto",
];

/**
 * 01-F · 新建任务 ① 写意图 (1:1 Penpot prototype alignment):
 * Borderless Linear-style composer with 2-slot assignment row, optional 18px title,
 * obsidian-ruled verbatim input, inline doc chips, and 4 compact metadata pills + overflow.
 */
export const TaskCreateStepInput: React.FC<TaskCreateStepInputProps> = ({
  title,
  rawInput,
  workspaceId,
  workspaceName,
  duePreset,
  urgencyLevel,
  executionLead,
  designatedAgentIds,
  policy,
  isolation,
  selectedDocIds,
  workspaces,
  agents,
  projectDocs,
  onChangeTitle,
  onChangeRawInput,
  onChangeWorkspaceId,
  onChangeDuePreset,
  onChangeUrgencyLevel,
  onChangeExecutionLead,
  onToggleDesignatedAgent,
  onChangePolicy,
  onChangeIsolation,
  onToggleDocId,
  onNext,
}) => {
  const { t } = useTranslation(["work", "chat", "common"]);
  const [openMenu, setOpenMenu] = useState<OpenMenu>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const closeMenu = useCallback(() => setOpenMenu(null), []);
  useDismissibleLayer(containerRef, openMenu !== null, closeMenu);
  const ime = useImeInput();

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const designatedAgents = useMemo(
    () =>
      designatedAgentIds
        .map((id) => agents.find((a) => a.id === id))
        .filter((a): a is Agent => Boolean(a)),
    [designatedAgentIds, agents]
  );

  const selectedDocs = useMemo(
    () => projectDocs.filter((d) => selectedDocIds.includes(d.id)),
    [projectDocs, selectedDocIds]
  );

  const toggleMenu = (menu: Exclude<OpenMenu, null>) => {
    setOpenMenu((cur) => (cur === menu ? null : menu));
  };

  return (
    <div className="tkc-step1 one-view-enter" ref={containerRef}>
      {/* Row 2 · Clean 2-Slot Assignment Row: 执行 | 指定人 */}
      <div className="tkc-assign-row">
        <span className="tkc-assign-label">{t("work:createV2.execLabel")}</span>
        <div className="tkc-pop-anchor">
          <button
            type="button"
            className="tkc-lead-pill"
            onClick={() => toggleMenu("lead")}
          >
            <span className="tkc-chief-dot">{t("chat:chief.shortMark")}</span>
            <span>
              {executionLead === "chief_auto"
                ? t("work:createV2.leadChiefAuto")
                : t("work:createV2.leadManual")}
            </span>
            <ChevronDownIcon size={11} />
          </button>
          {openMenu === "lead" && (
            <div className="tkc-menu one-popover-up">
              <button
                type="button"
                className={`tkc-menu-item ${executionLead === "chief_auto" ? "active" : ""}`}
                onClick={() => {
                  onChangeExecutionLead("chief_auto");
                  closeMenu();
                }}
              >
                <span className="tkc-chief-dot is-sm">{t("chat:chief.shortMark")}</span>
                <span>{t("work:createV2.leadChiefAuto")}</span>
              </button>
              <button
                type="button"
                className={`tkc-menu-item ${executionLead === "manual" ? "active" : ""}`}
                onClick={() => {
                  onChangeExecutionLead("manual");
                  closeMenu();
                }}
              >
                <span>{t("work:createV2.leadManual")}</span>
              </button>
            </div>
          )}
        </div>

        <span className="tkc-vsep" aria-hidden="true" />

        <span className="tkc-assign-label">{t("work:createV2.designatedLabel")}</span>
        <div className="tkc-designated-chips">
          {designatedAgents.map((ag) => (
            <span key={ag.id} className="tkc-person-chip">
              <AgentAvatar emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
              <span>{ag.name}</span>
              <button
                type="button"
                className="tkc-chip-x"
                aria-label={t("common:actions.delete")}
                onClick={() => onToggleDesignatedAgent(ag.id)}
              >
                ×
              </button>
            </span>
          ))}

          <div className="tkc-pop-anchor">
            <button
              type="button"
              className="tkc-add-person-btn"
              onClick={() => toggleMenu("people")}
            >
              <PlusIcon size={11.5} />
              <span>{t("work:createV2.addDesignatedBtn")}</span>
            </button>
            {openMenu === "people" && (
              <div className="tkc-menu tkc-menu-scroll one-popover-up">
                {agents.length === 0 ? (
                  <div className="tkc-menu-empty">{t("work:detail.assignReviewEmpty")}</div>
                ) : (
                  agents.map((ag) => {
                    const picked = designatedAgentIds.includes(ag.id);
                    return (
                      <button
                        key={ag.id}
                        type="button"
                        className={`tkc-menu-item ${picked ? "active" : ""}`}
                        onClick={() => {
                          onToggleDesignatedAgent(ag.id);
                          closeMenu();
                        }}
                      >
                        <AgentAvatar emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
                        <span className="tkc-menu-item-name">{ag.name}</span>
                        {ag.title && <span className="tkc-menu-item-sub">{ag.title}</span>}
                      </button>
                    );
                  })
                )}
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Row 3 · Borderless Optional 18px Title */}
      <input
        type="text"
        className="tkc-title-input"
        value={title}
        placeholder={t("work:createV2.titleOptionalPlaceholder")}
        onChange={(e) => onChangeTitle(e.target.value)}
      />

      {/* Row 4 · Obsidian-Ruled Frameless Verbatim Editor */}
      <div className="tkc-verbatim-wrap">
        <div className="tkc-obsidian-rule" aria-hidden="true" />
        <textarea
          className="tkc-verbatim-textarea"
          rows={4}
          autoFocus
          value={rawInput}
          placeholder={t("work:createV2.rawInputPlaceholder")}
          onChange={(e) => onChangeRawInput(e.target.value)}
          onCompositionStart={ime.onCompositionStart}
          onCompositionEnd={ime.onCompositionEnd}
          onKeyDown={(e) => {
            if (ime.isComposingEvent(e)) return;
            if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && rawInput.trim()) {
              e.preventDefault();
              onNext();
            }
          }}
        />
      </div>

      {/* Inline Attached Doc Chips */}
      {selectedDocs.length > 0 && (
        <div className="tkc-inline-docs">
          {selectedDocs.map((doc) => (
            <span key={doc.id} className="tkc-doc-chip">
              <FileTextIcon size={12} />
              <span>{doc.title}</span>
              <button
                type="button"
                className="tkc-chip-x"
                aria-label={t("common:actions.delete")}
                onClick={() => onToggleDocId(doc.id)}
              >
                ×
              </button>
            </span>
          ))}
        </div>
      )}

      {/* Row 5 · 4 Compact First-Principle Metadata Pills + Overflow */}
      <div className="tkc-meta-pills">
        {/* 1. Project */}
        <div className="tkc-pop-anchor">
          <button
            type="button"
            className="tkc-meta-pill"
            onClick={() => toggleMenu("project")}
          >
            <FolderIcon size={13} />
            <span className="tkc-meta-pill-text is-strong">{workspaceName}</span>
          </button>
          {openMenu === "project" && (
            <div className="tkc-menu tkc-menu-up tkc-menu-scroll one-popover-up">
              {rootWorkspaces.map((ws) => (
                <button
                  key={ws.id}
                  type="button"
                  className={`tkc-menu-item ${ws.id === workspaceId ? "active" : ""}`}
                  onClick={() => {
                    onChangeWorkspaceId(ws.id);
                    closeMenu();
                  }}
                >
                  <FolderIcon size={13} />
                  <span>{ws.name}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        {/* 2. Due expectation */}
        <div className="tkc-pop-anchor">
          <button
            type="button"
            className="tkc-meta-pill"
            onClick={() => toggleMenu("due")}
          >
            <ClockIcon size={12.5} />
            <span className="tkc-meta-pill-text">{t(`work:createV2.due.${duePreset}`)}</span>
          </button>
          {openMenu === "due" && (
            <div className="tkc-menu tkc-menu-up one-popover-up">
              {DUE_PRESETS.map((preset) => (
                <button
                  key={preset}
                  type="button"
                  className={`tkc-menu-item ${duePreset === preset ? "active" : ""}`}
                  onClick={() => {
                    onChangeDuePreset(preset);
                    closeMenu();
                  }}
                >
                  <span>{t(`work:createV2.due.${preset}`)}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        {/* 3. Urgency */}
        <div className="tkc-pop-anchor">
          <button
            type="button"
            className="tkc-meta-pill"
            onClick={() => toggleMenu("urgency")}
          >
            <span className={`tkc-urg-dot is-${urgencyLevel}`} aria-hidden="true" />
            <span className="tkc-meta-pill-text">{t(`work:createV2.urgency.${urgencyLevel}`)}</span>
          </button>
          {openMenu === "urgency" && (
            <div className="tkc-menu tkc-menu-up one-popover-up">
              {URGENCY_LEVELS.map((lvl) => (
                <button
                  key={lvl}
                  type="button"
                  className={`tkc-menu-item ${urgencyLevel === lvl ? "active" : ""}`}
                  onClick={() => {
                    onChangeUrgencyLevel(lvl);
                    closeMenu();
                  }}
                >
                  <span className={`tkc-urg-dot is-${lvl}`} aria-hidden="true" />
                  <span>{t(`work:createV2.urgency.${lvl}`)}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        {/* 4. Autonomy policy */}
        <div className="tkc-pop-anchor">
          <button
            type="button"
            className="tkc-meta-pill"
            onClick={() => toggleMenu("policy")}
          >
            <ShieldCheckIcon size={13} />
            <span className="tkc-meta-pill-text">{t(`work:createV2.policyShort.${policy}`)}</span>
          </button>
          {openMenu === "policy" && (
            <div className="tkc-menu tkc-menu-up tkc-menu-wide one-popover-up">
              {POLICIES.map((pol) => (
                <button
                  key={pol}
                  type="button"
                  className={`tkc-menu-item ${policy === pol ? "active" : ""}`}
                  onClick={() => {
                    onChangePolicy(pol);
                    closeMenu();
                  }}
                >
                  <span>{t(`work:createV2.policyShort.${pol}`)}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        {/* 5. Overflow (Isolation mode) */}
        <div className="tkc-pop-anchor">
          <button
            type="button"
            className="tkc-meta-pill is-icon"
            title={t("work:create.isolationLabel")}
            onClick={() => toggleMenu("more")}
          >
            <MoreHorizontalIcon size={14} />
          </button>
          {openMenu === "more" && (
            <div className="tkc-menu tkc-menu-up tkc-menu-wide one-popover-up">
              <div className="tkc-menu-head">{t("work:create.isolationLabel")}</div>
              <button
                type="button"
                className={`tkc-menu-item ${isolation === "sandbox" ? "active" : ""}`}
                onClick={() => {
                  onChangeIsolation("sandbox");
                  closeMenu();
                }}
              >
                <span>{t("work:isolation.sandbox")}</span>
              </button>
              <button
                type="button"
                className={`tkc-menu-item ${isolation === "in_place" ? "active" : ""}`}
                onClick={() => {
                  onChangeIsolation("in_place");
                  closeMenu();
                }}
              >
                <span>{t("work:isolation.in_place")}</span>
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
