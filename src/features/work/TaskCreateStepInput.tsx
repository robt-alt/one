import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  TaskDuePreset,
  TaskExecutionLead,
  TaskUrgencyLevel,
} from "@/features/work/taskProjection";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  AgentSquad,
  ApprovalPolicy,
  HumanMember,
  HumanTeam,
  IsolationMode,
  ProjectDoc,
  Workspace,
} from "@/shared/types/domain";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";
import {
  ChevronDownIcon,
  ClockIcon,
  FileTextIcon,
  FolderIcon,
  MoreHorizontalIcon,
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
  squadId: string;
  designatedMemberIds: string[];
  policy: ApprovalPolicy;
  isolation: IsolationMode;
  selectedDocIds: number[];
  workspaces: Workspace[];
  agentSquads: AgentSquad[];
  humanTeams: HumanTeam[];
  humanMembers: HumanMember[];
  projectDocs: ProjectDoc[];
  onChangeTitle: (val: string) => void;
  onChangeRawInput: (val: string) => void;
  onChangeWorkspaceId: (wsId: string) => void;
  onChangeDuePreset: (preset: TaskDuePreset) => void;
  onChangeUrgencyLevel: (level: TaskUrgencyLevel) => void;
  onSelectExecutionTarget: (lead: TaskExecutionLead, squadId: string) => void;
  onToggleDesignatedMember: (memberId: string) => void;
  onOpenHumanTeamsSetup: () => void;
  onOpenSquadsSetup: () => void;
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
  squadId,
  designatedMemberIds,
  policy,
  isolation,
  selectedDocIds,
  workspaces,
  agentSquads,
  humanTeams,
  humanMembers,
  projectDocs,
  onChangeTitle,
  onChangeRawInput,
  onChangeWorkspaceId,
  onChangeDuePreset,
  onChangeUrgencyLevel,
  onSelectExecutionTarget,
  onToggleDesignatedMember,
  onOpenHumanTeamsSetup,
  onOpenSquadsSetup,
  onChangePolicy,
  onChangeIsolation,
  onToggleDocId,
  onNext,
}) => {
  const { t } = useTranslation(["work", "chat", "common"]);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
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

  const activeSquad = useMemo(
    () => (squadId ? agentSquads.find((s) => s.id === squadId) || null : null),
    [squadId, agentSquads]
  );

  const teamNameById = useMemo(
    () => new Map(humanTeams.map((tm) => [tm.id, tm.name])),
    [humanTeams]
  );

  const designatedMembers = useMemo(
    () =>
      designatedMemberIds
        .map((id) => humanMembers.find((m) => m.id === id))
        .filter((m): m is HumanMember => Boolean(m)),
    [designatedMemberIds, humanMembers]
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
            <span
              className="tkc-chief-dot"
              style={
                activeSquad && !isAvatarImageUrl(activeSquad.avatarUrl)
                  ? { backgroundColor: activeSquad.avatarColor }
                  : undefined
              }
            >
              {activeSquad && isAvatarImageUrl(activeSquad.avatarUrl) ? (
                <img
                  className="tkc-chief-dot-img"
                  src={resolveMediaSrc(activeSquad.avatarUrl || "", uploadsDir)}
                  alt=""
                />
              ) : activeSquad ? (
                activeSquad.avatarText
              ) : (
                t("chat:chief.shortMark")
              )}
            </span>
            <span>
              {activeSquad
                ? activeSquad.name
                : executionLead === "chief_auto"
                  ? t("work:createV2.leadChiefAuto")
                  : t("work:createV2.leadManual")}
            </span>
            <ChevronDownIcon size={11} />
          </button>
          {openMenu === "lead" && (
            <div className="tkc-menu tkc-menu-wide tkc-menu-scroll one-popover-up">
              <button
                type="button"
                className={`tkc-menu-item ${!activeSquad && executionLead === "chief_auto" ? "active" : ""}`}
                onClick={() => {
                  onSelectExecutionTarget("chief_auto", "");
                  closeMenu();
                }}
              >
                <span className="tkc-chief-dot is-sm">{t("chat:chief.shortMark")}</span>
                <span>{t("work:createV2.leadChiefAuto")}</span>
              </button>

              {agentSquads.length > 0 && (
                <>
                  <div className="tkc-menu-head">{t("work:createV2.squadsMenuHead")}</div>
                  {agentSquads.map((sq) => (
                    <button
                      key={sq.id}
                      type="button"
                      className={`tkc-menu-item ${squadId === sq.id ? "active" : ""}`}
                      onClick={() => {
                        onSelectExecutionTarget("manual", sq.id);
                        closeMenu();
                      }}
                    >
                      <span
                        className="tkc-chief-dot is-sm"
                        style={
                          isAvatarImageUrl(sq.avatarUrl)
                            ? undefined
                            : { backgroundColor: sq.avatarColor }
                        }
                      >
                        {isAvatarImageUrl(sq.avatarUrl) ? (
                          <img
                            className="tkc-chief-dot-img"
                            src={resolveMediaSrc(sq.avatarUrl || "", uploadsDir)}
                            alt=""
                          />
                        ) : (
                          sq.avatarText || sq.name.slice(0, 1)
                        )}
                      </span>
                      <span className="tkc-menu-item-name">{sq.name}</span>
                      <span className="tkc-menu-item-sub">{sq.memberAgentIds.length}</span>
                    </button>
                  ))}
                </>
              )}

              <button
                type="button"
                className="tkc-menu-item"
                onClick={() => {
                  closeMenu();
                  onOpenSquadsSetup();
                }}
              >
                <span>{t("work:createV2.manageSquadsOption")}</span>
              </button>
            </div>
          )}
        </div>

        <span className="tkc-vsep" aria-hidden="true" />

        <span className="tkc-assign-label">{t("work:createV2.designatedLabel")}</span>
        <div className="tkc-designated-chips">
          {designatedMembers.map((member) => (
            <span key={member.id} className="tkc-person-chip">
              <span className="tkc-human-dot">
                {member.avatarText || member.name.slice(0, 1)}
              </span>
              <span>{member.name}</span>
              <button
                type="button"
                className="tkc-chip-x"
                aria-label={t("common:actions.delete")}
                onClick={() => onToggleDesignatedMember(member.id)}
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
              <span>{t("work:createV2.addDesignatedBtn")}</span>
            </button>
            {openMenu === "people" && (
              <div className="tkc-menu tkc-menu-wide tkc-menu-scroll one-popover-up">
                {humanMembers.length === 0 ? (
                  <div className="tkc-menu-empty-stack">
                    <div className="tkc-menu-empty">{t("work:createV2.noHumanMembersHint")}</div>
                    <button
                      type="button"
                      className="tkc-menu-item"
                      onClick={() => {
                        closeMenu();
                        onOpenHumanTeamsSetup();
                      }}
                    >
                      <span>{t("work:createV2.goAddHumanMemberOption")}</span>
                    </button>
                  </div>
                ) : (
                  humanMembers.map((member) => {
                    const picked = designatedMemberIds.includes(member.id);
                    const teamName = teamNameById.get(member.teamId) || "";
                    return (
                      <button
                        key={member.id}
                        type="button"
                        className={`tkc-menu-item ${picked ? "active" : ""}`}
                        onClick={() => {
                          onToggleDesignatedMember(member.id);
                          closeMenu();
                        }}
                      >
                        <span className="tkc-human-dot">
                          {member.avatarText || member.name.slice(0, 1)}
                        </span>
                        <span className="tkc-menu-item-name">{member.name}</span>
                        <span className="tkc-menu-item-sub">
                          {member.roleTitle || teamName}
                        </span>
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
