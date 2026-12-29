import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { TaskAssigneePickerModal } from "@/features/work/TaskAssigneePickerModal";
import type {
  TaskDuePreset,
  TaskExecutionMode,
  TaskUrgencyLevel,
} from "@/features/work/taskProjection";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  Agent,
  AgentSquad,
  ApprovalPolicy,
  BorrowedAgentLease,
  HumanMember,
  HumanSharedAgentOffer,
  HumanTeam,
  IsolationMode,
  ProjectDoc,
  Workspace,
} from "@/shared/types/domain";
import { AgentAvatar, UserAvatar } from "@/shared/ui/Avatar";
import {
  ChevronDownIcon,
  ClockIcon,
  FileTextIcon,
  FolderIcon,
  MoreHorizontalIcon,
  ShieldCheckIcon,
} from "@/shared/ui/Icons";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";

export interface ExecutionTargetSelection {
  mode: TaskExecutionMode;
  humanOwnerMemberId?: string;
  squadId?: string;
  singleAgentId?: string;
  borrowOfferId?: string;
  borrowMemberId?: string;
  borrowMode?: "clone" | "full";
}

interface TaskCreateStepInputProps {
  title: string;
  rawInput: string;
  workspaceId: string;
  workspaceName: string;
  duePreset: TaskDuePreset;
  urgencyLevel: TaskUrgencyLevel;
  executionMode: TaskExecutionMode;
  humanOwnerMemberId: string;
  squadId: string;
  singleAgentId: string;
  borrowOfferId: string;
  borrowMemberId: string;
  policy: ApprovalPolicy;
  isolation: IsolationMode;
  selectedDocIds: number[];
  workspaces: Workspace[];
  agents: Agent[];
  agentSquads: AgentSquad[];
  borrowedLeases: BorrowedAgentLease[];
  humanTeams: HumanTeam[];
  humanMembers: HumanMember[];
  projectDocs: ProjectDoc[];
  onChangeTitle: (val: string) => void;
  onChangeRawInput: (val: string) => void;
  onChangeWorkspaceId: (wsId: string) => void;
  onChangeDuePreset: (preset: TaskDuePreset) => void;
  onChangeUrgencyLevel: (level: TaskUrgencyLevel) => void;
  onSelectExecutionTarget: (sel: ExecutionTargetSelection) => void;
  onOpenHumanTeamsSetup: () => void;
  onOpenSquadsSetup: () => void;
  onChangePolicy: (policy: ApprovalPolicy) => void;
  onChangeIsolation: (mode: IsolationMode) => void;
  onToggleDocId: (docId: number) => void;
  initialPickerFocus?: "owner" | "agent" | null;
  onPickerOpenChange?: (open: boolean) => void;
  onNext: () => void;
}

type OpenMenu =
  | null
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
 * 01-F · 新建任务 ① 写意图 (1:1 Penpot parametric alignment):
 * Unified 4-type execution assignee (Chief Auto / Squad / Direct Agent / Quick-Borrow Teammate Agent),
 * human collaborators, borderless 18px title, obsidian-ruled verbatim editor, doc chips, and 4 metadata pills.
 */
export const TaskCreateStepInput: React.FC<TaskCreateStepInputProps> = ({
  title,
  rawInput,
  workspaceId,
  workspaceName,
  duePreset,
  urgencyLevel,
  executionMode,
  humanOwnerMemberId,
  squadId,
  singleAgentId,
  borrowOfferId,
  borrowMemberId,
  policy,
  isolation,
  selectedDocIds,
  workspaces,
  agents,
  agentSquads,
  borrowedLeases,
  humanTeams,
  humanMembers,
  projectDocs,
  onChangeTitle,
  onChangeRawInput,
  onChangeWorkspaceId,
  onChangeDuePreset,
  onChangeUrgencyLevel,
  onSelectExecutionTarget,
  onOpenHumanTeamsSetup,
  onOpenSquadsSetup,
  onChangePolicy,
  onChangeIsolation,
  onToggleDocId,
  initialPickerFocus = null,
  onPickerOpenChange,
  onNext,
}) => {
  const { t } = useTranslation(["work", "chat", "common"]);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const userProfile = useAppStore((s) => s.userProfile);
  const [openMenu, setOpenMenu] = useState<OpenMenu>(null);
  const [pickerFocus, setPickerFocus] = useState<"owner" | "agent" | null>(initialPickerFocus);
  const activeAnchorRef = useRef<HTMLDivElement | null>(null);
  const closeMenu = useCallback(() => {
    setOpenMenu(null);
  }, []);
  useDismissibleLayer(activeAnchorRef, openMenu !== null, closeMenu);
  const bindAnchor = (menu: Exclude<OpenMenu, null>) => (el: HTMLDivElement | null) => {
    if (openMenu === menu) {
      activeAnchorRef.current = el;
    }
  };
  const openAssigneePicker = (focus: "owner" | "agent") => {
    setOpenMenu(null);
    setPickerFocus(focus);
    onPickerOpenChange?.(true);
  };
  const closeAssigneePicker = () => {
    setPickerFocus(null);
    onPickerOpenChange?.(false);
  };
  const ime = useImeInput();

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const selfDisplayName =
    userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel");

  const activeHumanOwner = useMemo(
    () =>
      humanOwnerMemberId
        ? humanMembers.find((m) => m.id === humanOwnerMemberId) || null
        : null,
    [humanOwnerMemberId, humanMembers]
  );

  const isHumanDirect = executionMode === "human_member" && Boolean(activeHumanOwner);

  const activeSquad = useMemo(
    () => (executionMode === "squad" && squadId ? agentSquads.find((s) => s.id === squadId) || null : null),
    [executionMode, squadId, agentSquads]
  );

  const activeSingleAgent = useMemo(
    () =>
      executionMode === "single_agent" && singleAgentId
        ? agents.find((a) => a.id === singleAgentId) || null
        : null,
    [executionMode, singleAgentId, agents]
  );

  const sharedOffers = useMemo(() => {
    const out: Array<{ member: HumanMember; offer: HumanSharedAgentOffer }> = [];
    for (const member of humanMembers) {
      if (member.isSelf) continue;
      for (const offer of member.sharedAgents || []) {
        if (offer.allowClone || offer.allowFull) {
          out.push({ member, offer });
        }
      }
    }
    return out;
  }, [humanMembers]);

  const activeBorrowOffer = useMemo(
    () =>
      executionMode === "borrow_offer" && borrowOfferId
        ? sharedOffers.find(
            (item) =>
              item.offer.id === borrowOfferId &&
              (!borrowMemberId || item.member.id === borrowMemberId)
          ) || null
        : null,
    [executionMode, borrowOfferId, borrowMemberId, sharedOffers]
  );

  const selectedDocs = useMemo(
    () => projectDocs.filter((d) => selectedDocIds.includes(d.id)),
    [projectDocs, selectedDocIds]
  );

  const toggleMenu = (menu: Exclude<OpenMenu, null>) => {
    setOpenMenu((cur) => (cur === menu ? null : menu));
  };

  const renderAgentInlineContent = () => {
    if (isHumanDirect) {
      return (
        <span className="tkc-inline-empty">{t("work:createV2.aiSlotEmptyPlaceholder")}</span>
      );
    }
    if (activeSquad) {
      return (
        <>
          <span
            className="tkc-inline-chief-av"
            style={
              isAvatarImageUrl(activeSquad.avatarUrl)
                ? undefined
                : { backgroundColor: activeSquad.avatarColor }
            }
          >
            {isAvatarImageUrl(activeSquad.avatarUrl) ? (
              <img
                className="tkc-chief-dot-img"
                src={resolveMediaSrc(activeSquad.avatarUrl || "", uploadsDir)}
                alt=""
              />
            ) : (
              activeSquad.avatarText || activeSquad.name.slice(0, 1)
            )}
          </span>
          <span className="tkc-inline-name">{activeSquad.name}</span>
        </>
      );
    }
    if (activeSingleAgent) {
      return (
        <>
          <AgentAvatar
            emoji={activeSingleAgent.avatar_emoji}
            color={activeSingleAgent.avatar_color}
            size="sm"
          />
          <span className="tkc-inline-name">{activeSingleAgent.name}</span>
        </>
      );
    }
    if (activeBorrowOffer) {
      return (
        <>
          <AgentAvatar
            emoji={activeBorrowOffer.offer.avatarEmoji}
            color={activeBorrowOffer.offer.avatarColor}
            size="sm"
          />
          <span className="tkc-inline-name">
            {activeBorrowOffer.offer.name} · {activeBorrowOffer.member.name}
          </span>
        </>
      );
    }
    return (
      <>
        <span className="tkc-inline-chief-av">{t("chat:chief.shortMark")}</span>
        <span className="tkc-inline-name">{t("work:createV2.chiefAgentLabel")}</span>
      </>
    );
  };

  return (
    <div className="tkc-step1 one-view-enter">
      {/* Row 2 · Borderless Inline Assignee Bar -> opens spacious TaskAssigneePickerModal */}
      <div className="tkc-assign-inline-row">
        <span className="tkc-assign-inline-label">{t("work:createV2.assignToLabel")}</span>

        <button
          type="button"
          className={`tkc-inline-entity-btn ${pickerFocus === "owner" ? "is-open" : ""}`}
          onClick={() => openAssigneePicker("owner")}
        >
          {activeHumanOwner ? (
            <>
              <span className="tkc-inline-human-av">
                {activeHumanOwner.avatarText || activeHumanOwner.name.slice(0, 1)}
              </span>
              <span className="tkc-inline-name">{activeHumanOwner.name}</span>
            </>
          ) : (
            <>
              <span className="tkc-inline-user-av">
                <UserAvatar size="sm" />
              </span>
              <span className="tkc-inline-name">{selfDisplayName}</span>
            </>
          )}
        </button>

        <button
          type="button"
          className={`tkc-inline-entity-btn is-agent-slot ${pickerFocus === "agent" ? "is-open" : ""}`}
          onClick={() => openAssigneePicker("agent")}
        >
          {renderAgentInlineContent()}
          <ChevronDownIcon size={13} className="tkc-inline-chev" />
        </button>
      </div>

      {pickerFocus !== null && (
        <TaskAssigneePickerModal
          pickerMode={pickerFocus}
          executionMode={executionMode}
          humanOwnerMemberId={humanOwnerMemberId}
          squadId={squadId}
          singleAgentId={singleAgentId}
          borrowOfferId={borrowOfferId}
          borrowMemberId={borrowMemberId}
          agents={agents}
          agentSquads={agentSquads}
          borrowedLeases={borrowedLeases}
          humanTeams={humanTeams}
          humanMembers={humanMembers}
          onConfirm={onSelectExecutionTarget}
          onOpenHumanTeamsSetup={onOpenHumanTeamsSetup}
          onOpenSquadsSetup={onOpenSquadsSetup}
          onClose={closeAssigneePicker}
        />
      )}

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
            if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && (rawInput.trim() || title.trim())) {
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
        <div className="tkc-pop-anchor" ref={bindAnchor("project")}>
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
        <div className="tkc-pop-anchor" ref={bindAnchor("due")}>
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
        <div className="tkc-pop-anchor" ref={bindAnchor("urgency")}>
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

        {/* 4. Autonomy policy (AI execution only) */}
        {!isHumanDirect && (
          <div className="tkc-pop-anchor" ref={bindAnchor("policy")}>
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
        )}

        {/* 5. Overflow (Isolation mode, AI execution only) */}
        {!isHumanDirect && (
          <div className="tkc-pop-anchor" ref={bindAnchor("more")}>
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
        )}
      </div>
    </div>
  );
};
