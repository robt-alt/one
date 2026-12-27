import { memo, useMemo, useRef } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { GoalShiftPromptCard } from "@/features/chat/GoalShiftPromptCard";
import { HandoffCardView } from "@/features/chat/HandoffCardView";
import { HuddleProgressCard } from "@/features/chat/HuddleProgressCard";
import { MessageActionChips, type MessageActionItem } from "@/features/chat/MessageActionChips";
import { RelayTraceStrip } from "@/features/chat/RelayTraceStrip";
import { RoomDocCards } from "@/features/chat/RoomDocCards";
import { ThinkingBlock } from "@/features/chat/ThinkingBlock";
import { UsageMetaPill, parseTurnUsage } from "@/features/chat/UsageTelemetryPopover";
import { ReferenceChipBar } from "@/shared/mentions/ReferenceChipBar";
import { ipc } from "@/shared/api/ipcClient";
import { FEATURE_FLAGS } from "@/shared/config/features";
import type {
  ApprovalPolicy,
  ExecutionStep,
  GoalShiftMeta,
  HandoffCard,
  HandoffDocRef,
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
  Memory,
  Message,
  MessageReference,
  MessageRoomDocRef,
  Room,
  RoomMember,
  WritePermissionRequestMeta,
} from "@/shared/types/domain";
import { AgentAvatar, UserAvatar } from "@/shared/ui/Avatar";
import { CopyButton } from "@/shared/ui/CopyButton";
import { ExecutionTimeline } from "@/shared/ui/ExecutionTimeline";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { getAgentRoleLabel, normalizeAgentRoleKey } from "@/shared/utils/agentRoles";
import {
  extractMarkdownTitle,
  fileBadgeInfo,
  formatFileSize,
  formatTimestamp,
} from "@/shared/utils/formatters";
import { resolveMediaSrc } from "@/shared/utils/media";
import { formatMessageText } from "@/shared/utils/messageText";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

export interface MessageRowProps {
  m: Message;
  roomId: string;
  roomName: string;
  roomKind: Room["kind"];
  roomWorkspaceId: string;
  isRoomDissolved: boolean;
  member: RoomMember | undefined;
  isHighlighted: boolean;
  isLaunching: boolean;
  isLaunchedSource: boolean;
  hasEligiblePipelineMember: boolean;
  workAutonomyPolicy: ApprovalPolicy;
  uploadsDir: string;
  effectiveRoomCwd: string;
  traceSteps: Message[];
  liveAgents: LiveThinkingEntry[];
  liveAdmin: LiveAdminRoutingEntry | null;
  savedMemoriesForMsg: Memory[];
  onSelectFile: (fp: string) => void;
  onLocateMessage: (targetMsgId: number) => void;
  onSetLaunchingMsgId: (id: number | null) => void;
}

/**
 * Memoized single chat message row (system notice, user bubble, or agent bubble with
 * timeline, reasoning, references, attachments, relay trace, and action chips).
 */
export const MessageRow: React.FC<MessageRowProps> = memo(
  ({
    m,
    roomId,
    roomName,
    roomKind,
    roomWorkspaceId,
    isRoomDissolved,
    member,
    isHighlighted,
    isLaunching,
    isLaunchedSource,
    hasEligiblePipelineMember,
    workAutonomyPolicy,
    uploadsDir,
    effectiveRoomCwd,
    traceSteps,
    liveAgents,
    liveAdmin,
    savedMemoriesForMsg,
    onSelectFile,
    onLocateMessage,
    onSetLaunchingMsgId,
  }) => {
    const { t } = useTranslation(["chat", "common", "work"]);
    const appendToComposer = useAppStore((s) => s.appendToComposer);
    const selectRoom = useAppStore((s) => s.selectRoom);
    const openModal = useAppStore((s) => s.openModal);
    const openMemoryDrawer = useAppStore((s) => s.openMemoryDrawer);
    const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
    const openRoomDocDock = useAppStore((s) => s.openRoomDocDock);
    const openProjectVault = useAppStore((s) => s.openProjectVault);
    const setTab = useAppStore((s) => s.setTab);
    const setVaultSubTab = useAppStore((s) => s.setVaultSubTab);
    const openLightbox = useAppStore((s) => s.openLightbox);
    const toast = useAppStore((s) => s.toast);
    const huddleConclusionRoomIdForCheck =
      Boolean(m.meta?.is_huddle_conclusion) && typeof m.meta?.huddle_room_id === "string"
        ? m.meta.huddle_room_id
        : "";
    const huddleConclusionRoomExists = useAppStore((s) =>
      Boolean(
        huddleConclusionRoomIdForCheck &&
          s.rooms.some((r) => r.id === huddleConclusionRoomIdForCheck)
      )
    );
    const canOpenPeerReview = useAppStore((s) => {
      if (
        roomKind !== "group" ||
        isRoomDissolved ||
        m.sender_type !== "agent" ||
        !m.sender_id ||
        Boolean(m.meta?.is_error) ||
        Boolean(m.meta?.is_reroute) ||
        Boolean(m.meta?.is_huddle_conclusion) ||
        Boolean(m.meta?.is_huddle_opening)
      ) {
        return false;
      }
      const curRoom = s.rooms.find((r) => r.id === roomId);
      if (!curRoom || (curRoom.parent_room_id || "").trim()) return false;
      const senderMember = curRoom.members.find((mem) => mem.id === m.sender_id);
      if (!senderMember?.is_role_lead) return false;
      const roleKey = normalizeAgentRoleKey(senderMember.title);
      const hasSameRolePeer = curRoom.members.some(
        (mem) =>
          mem.id !== senderMember.id &&
          mem.id !== curRoom.admin_agent_id &&
          normalizeAgentRoleKey(mem.title) === roleKey
      );
      if (!hasSameRolePeer) return false;
      const hasLiveHuddleForRole = s.rooms.some(
        (r) =>
          (r.parent_room_id || "").trim() === curRoom.id &&
          !r.dissolved_at &&
          r.huddle_status !== "concluded" &&
          r.huddle_status !== "terminated" &&
          (r.huddle_lead_agent_id === senderMember.id ||
            normalizeAgentRoleKey(r.huddle_role_key) === roleKey)
      );
      return !hasLiveHuddleForRole;
    });
    const retryingRef = useRef(false);
    const peerReviewingRef = useRef(false);

    const resolveRoomRootWsId = () => {
      const wsList = useAppStore.getState().workspaces;
      return resolveRootWorkspace(wsList, roomWorkspaceId)?.id || roomWorkspaceId || "";
    };

    const refOpenActions = useMemo(
      () => ({
        openProjectSpaceDrawer: (docId?: number | null) => openProjectSpaceDrawer(docId ?? null),
        openVaultSkills: () => {
          setVaultSubTab("skills");
          setTab("vault");
        },
      }),
      [openProjectSpaceDrawer, setTab, setVaultSubTab]
    );

    const renderedText = formatMessageText(m, t);
    if (m.sender_type === "system") {
      const workOrderId =
        m.meta?.is_work_order_card && typeof m.meta?.work_order_id === "string"
          ? m.meta.work_order_id
          : null;
      if (workOrderId) {
        return null;
      }
      if (Boolean(m.meta?.is_huddle_card)) {
        return <HuddleProgressCard message={m} />;
      }
      if (Boolean(m.meta?.is_room_milestone_marker)) {
        return (
          <div
            data-msg-id={m.id}
            className={`msg-milestone-divider ${isHighlighted ? "is-jump-highlight" : ""}`}
          >
            <span className="msg-milestone-divider-line" />
            <span className="msg-milestone-divider-pill">
              <span className="msg-milestone-divider-text">{renderedText}</span>
              <button
                type="button"
                className="msg-milestone-divider-action"
                onClick={() => openMemoryDrawer("milestones")}
              >
                {t("chat:memoryDrawer.milestones.viewSummaryBtn")}
              </button>
            </span>
            <span className="msg-milestone-divider-line" />
          </div>
        );
      }
      if (Boolean(m.meta?.is_goal_shift_prompt) && m.meta?.goal_shift && typeof m.meta.goal_shift === "object") {
        return (
          <GoalShiftPromptCard
            roomId={roomId}
            msgId={m.id}
            goalShift={m.meta.goal_shift as GoalShiftMeta}
            isRoomDissolved={isRoomDissolved}
            isHighlighted={isHighlighted}
          />
        );
      }
      return (
        <div
          data-msg-id={m.id}
          className={`msg-system ${isHighlighted ? "is-jump-highlight" : ""}`}
        >
          {renderedText}
        </div>
      );
    }

    const isUser = m.sender_type === "user";
    const emoji =
      member?.avatar_emoji ||
      (typeof m.meta?.avatar_emoji === "string" ? m.meta.avatar_emoji : "🤖");
    const color =
      member?.avatar_color ||
      (typeof m.meta?.avatar_color === "string" ? m.meta.avatar_color : "#1456f0");
    const provider =
      member?.provider ||
      (typeof m.meta?.provider === "string" ? m.meta.provider : "");
    const durationMs = typeof m.meta?.duration_ms === "number" ? m.meta.duration_ms : null;
    const turnUsage = !isUser ? parseTurnUsage(m.meta?.usage) : null;
    const isError = Boolean(m.meta?.is_error);
    const isIntervention = Boolean(m.meta?.is_admin_intervention);
    const isReroute = Boolean(m.meta?.is_reroute);
    const rerouteTargetRole =
      typeof m.meta?.reroute_target_role === "string" ? m.meta.reroute_target_role : "";
    const rerouteReason =
      typeof m.meta?.reroute_reason === "string" ? m.meta.reroute_reason : "";
    const thinkingText = typeof m.meta?.thinking === "string" ? m.meta.thinking.trim() : "";
    const activitySteps: ExecutionStep[] = Array.isArray(m.meta?.activity_steps)
      ? (m.meta.activity_steps as ExecutionStep[])
      : [];
    const nextHint = typeof m.meta?.next_hint === "string" ? m.meta.next_hint : "";
    const handoffStatus =
      typeof m.meta?.handoff_status === "string" ? m.meta.handoff_status : "";
    const msgRefs: MessageReference[] = Array.isArray(m.meta?.references)
      ? (m.meta.references as MessageReference[])
      : [];
    const fetchedTopics = Array.isArray(m.meta?.fetched_topics)
      ? (m.meta.fetched_topics as number[])
      : [];
    const fetchedDocs = Array.isArray(m.meta?.fetched_docs)
      ? (m.meta.fetched_docs as Array<{ id: number; title?: string; version?: number }>)
      : [];
    const fetchedRoomDocs = Array.isArray(m.meta?.fetched_room_docs)
      ? (m.meta.fetched_room_docs as Array<{ id: number; title?: string; version?: number }>)
      : [];
    const writtenRoomDocs = Array.isArray(m.meta?.room_docs)
      ? (m.meta.room_docs as MessageRoomDocRef[]).filter(
          (item): item is MessageRoomDocRef =>
            typeof item?.id === "number" && item.id > 0
        )
      : [];
    const handoffCard: HandoffCard | null = (() => {
      const raw = m.meta?.handoff_card;
      if (!raw || typeof raw !== "object") return null;
      const obj = raw as Record<string, unknown>;
      const to_agent_ids = Array.isArray(obj.to_agent_ids)
        ? obj.to_agent_ids.filter((x): x is string => typeof x === "string" && x.trim().length > 0)
        : [];
      const to_names = Array.isArray(obj.to_names)
        ? obj.to_names.filter((x): x is string => typeof x === "string" && x.trim().length > 0)
        : [];
      const task = typeof obj.task === "string" ? obj.task.trim() : "";
      if (to_names.length === 0 || !task) return null;
      const provided = Array.isArray(obj.provided)
        ? obj.provided.filter((x): x is string => typeof x === "string" && x.trim().length > 0)
        : [];
      const room_docs: HandoffDocRef[] = Array.isArray(obj.room_docs)
        ? obj.room_docs
            .filter(
              (d): d is Record<string, unknown> =>
                Boolean(d && typeof d === "object" && typeof (d as { id?: unknown }).id === "number")
            )
            .map((d) => ({
              id: Number(d.id),
              title: typeof d.title === "string" ? d.title : `#${d.id}`,
              version: typeof d.version === "number" ? d.version : 1,
            }))
        : [];
      return { to_agent_ids, to_names, task, provided, room_docs };
    })();
    const citedDocs = Array.isArray(m.meta?.cited_docs)
      ? (m.meta.cited_docs as Array<{ id: number; title?: string }>).filter(
          (cd) => !fetchedDocs.some((fd) => fd.id === cd.id)
        )
      : [];
    const msgSummary = typeof m.meta?.summary === "string" ? m.meta.summary.trim() : "";
    const selfUpdates = Array.isArray(m.meta?.self_updates)
      ? (m.meta.self_updates as string[])
      : [];
    const learned = Array.isArray(m.meta?.learned)
      ? (m.meta.learned as Array<{ title: string }>)
      : [];
    const suggestedLearnings = Array.isArray(m.meta?.suggested_learnings)
      ? (m.meta.suggested_learnings as Array<{ title?: string; content?: string }>).filter(
          (item): item is { title: string; content: string } =>
            typeof item?.title === "string" &&
            item.title.trim().length > 0 &&
            typeof item?.content === "string" &&
            item.content.trim().length > 0
        )
      : [];
    const totalTraceCount = traceSteps.length + liveAgents.length + (liveAdmin ? 1 : 0);
    const copyableText = !isReroute ? renderedText.trim() : "";

    return (
      <div
        data-msg-id={m.id}
        className={`msg-row ${isUser ? "is-user" : ""} ${
          isHighlighted ? "is-jump-highlight" : ""
        }`}
      >
        {isUser ? (
          <button
            type="button"
            className="msg-avatar-btn"
            title={t("chat:userProfileModal.title")}
            onClick={() => openModal({ type: "userProfile", roomId })}
          >
            <UserAvatar size="sm" />
          </button>
        ) : (
          <button
            type="button"
            className="msg-avatar-btn"
            onClick={() => {
              if (member) {
                openModal({ type: "memberDetail", roomId, agentId: member.id });
              }
            }}
          >
            <AgentAvatar emoji={emoji} color={color} size="sm" />
          </button>
        )}

        <div className="msg-col">
          <div className="msg-meta">
            {isUser && roomKind !== "self" && copyableText && (
              <CopyButton
                text={copyableText}
                className="chip-btn chip-btn-copy msg-meta-copy"
                iconSize={11.5}
                iconOnly
              />
            )}
            <span className="msg-sender">{m.sender_name}</span>
            {!isUser && provider && <span className="badge provider">{provider}</span>}
            {isIntervention && (
              <span className="badge warn">{t("chat:message.adminIntervention")}</span>
            )}
            {isReroute && (
              <span className="badge primary">{t("chat:message.rerouteBadge")}</span>
            )}
            {Boolean(m.meta?.is_work_conclusion) && (
              <span className="badge ok">📋 {t("chat:message.workConclusionBadge")}</span>
            )}
            {Boolean(m.meta?.is_huddle_conclusion) && (
              <span className="badge primary">
                🧩 {t("chat:message.huddleConclusionBadge")}
              </span>
            )}
            {isError && <span className="badge err">{t("chat:message.errorBadge")}</span>}
            {handoffStatus === "APPROVED" && (
              <span className="badge ok">{t("chat:message.handoffApproved")}</span>
            )}
            {handoffStatus === "BLOCK" && (
              <span className="badge err">{t("chat:message.handoffBlock")}</span>
            )}
            {handoffStatus === "NEED_HUMAN" && !isIntervention && (
              <span className="badge warn">{t("chat:message.handoffNeedHuman")}</span>
            )}
            <span>{formatTimestamp(m.created_at)}</span>
            {durationMs !== null && (
              <span>{t("chat:message.duration", { sec: (durationMs / 1000).toFixed(1) })}</span>
            )}
            {turnUsage && <UsageMetaPill usage={turnUsage} />}
          </div>

          <div
            className={`msg-bubble ${isError ? "is-error" : ""} ${
              isIntervention ? "is-intervention" : ""
            } ${isReroute ? "is-reroute" : ""}`}
          >
            {isReroute ? (
              <div className="msg-reroute-card">
                <div className="msg-reroute-main">
                  <span className="msg-reroute-arrow">↪</span>
                  <span>
                    {rerouteTargetRole
                      ? t("chat:message.rerouteToRole", {
                          role: getAgentRoleLabel(rerouteTargetRole, t),
                        })
                      : t("chat:message.rerouteGeneric")}
                  </span>
                </div>
                {rerouteReason && (
                  <div className="msg-reroute-reason">
                    {t("chat:message.rerouteReason", { reason: rerouteReason })}
                  </div>
                )}
              </div>
            ) : (
              <>
                {!isUser && activitySteps.length > 0 && (
                  <ExecutionTimeline
                    steps={activitySteps}
                    isRunning={false}
                    elapsedMs={durationMs}
                    compact
                    defaultExpanded={false}
                    onSelectFile={onSelectFile}
                  />
                )}
                {thinkingText && <ThinkingBlock content={thinkingText} />}
                {renderedText && <MarkdownView content={renderedText} baseCwd={effectiveRoomCwd} />}
              </>
            )}
            {msgRefs.length > 0 && (
              <ReferenceChipBar
                references={msgRefs}
                variant="message"
                openActions={refOpenActions}
              />
            )}
            {m.attachments.length > 0 && (
              <div className="msg-attachments">
                {m.attachments.map((att, idx) => {
                  const isImg = att.mime.startsWith("image/");
                  const src = resolveMediaSrc(att.url, uploadsDir, att.path);
                  if (isImg && src) {
                    return (
                      <img
                        key={idx}
                        className="msg-att-img"
                        src={src}
                        alt={att.name}
                        onClick={() => openLightbox(src)}
                      />
                    );
                  }
                  const badge = fileBadgeInfo(att.name, att.mime);
                  return (
                    <div key={idx} className="msg-att-file">
                      <span
                        className="att-ext-pill"
                        style={{ backgroundColor: badge.bg, color: badge.color }}
                      >
                        {badge.label}
                      </span>
                      <span>{att.name}</span>
                      {att.size > 0 && (
                        <span style={{ color: "var(--text-muted)", fontSize: 11 }}>
                          {formatFileSize(att.size)}
                        </span>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {!isUser && writtenRoomDocs.length > 0 && (
            <RoomDocCards
              roomId={roomId}
              refs={writtenRoomDocs}
              isRoomDissolved={isRoomDissolved}
            />
          )}

          {!isUser && handoffCard && (
            <HandoffCardView roomId={roomId} card={handoffCard} />
          )}

          {isUser && totalTraceCount > 0 && (
            <RelayTraceStrip
              traceSteps={traceSteps}
              liveAgents={liveAgents}
              liveAdmin={liveAdmin}
              onLocateMessage={onLocateMessage}
            />
          )}

          {isUser && roomKind === "self" && m.content.trim().length > 0 && (
            <div className="msg-chips" style={{ justifyContent: "flex-end" }}>
              {copyableText && (
                <CopyButton
                  text={copyableText}
                  className="chip-btn chip-btn-copy"
                  iconSize={12.5}
                  iconOnly
                />
              )}
              <MessageActionChips
                actions={[
                  {
                    key: "save-doc",
                    label: `📄 ${t("chat:message.saveToProjectSpace")}`,
                    onClick: () => {
                      const autoTitle = extractMarkdownTitle(m.content);
                      openModal({
                        type: "projectDoc",
                        existing: null,
                        workspaceId: "",
                        prefill: {
                          title: autoTitle,
                          category: "note",
                          summary: m.content.replace(/\s+/g, " ").trim().slice(0, 80),
                          content: m.content,
                          source_room_id: roomId,
                          source_room_name: roomName,
                          source_msg_id: m.id,
                          author_name: m.sender_name,
                        },
                      });
                    },
                  },
                  ...(FEATURE_FLAGS.VAULT_ENABLED
                    ? [
                        {
                          key: "save-memory",
                          label: `💡 ${t("chat:message.saveMemory")}`,
                          onClick: () =>
                            openModal({
                              type: "memory",
                              existing: null,
                              prefill: {
                                title: m.content.replace(/\s+/g, " ").slice(0, 28),
                                content: m.content.slice(0, 500),
                                scope: "global",
                                agent_id: null,
                                source_room_id: roomId,
                                source_msg_id: m.id,
                              },
                            }),
                        },
                      ]
                    : []),
                ]}
              />
            </div>
          )}

          {!isUser && (() => {
            const isWorkConclusion = Boolean(m.meta?.is_work_conclusion);
            const huddleConclusionRoomId =
              Boolean(m.meta?.is_huddle_conclusion) &&
              typeof m.meta?.huddle_room_id === "string"
                ? m.meta.huddle_room_id
                : "";
            const writePermReq = m.meta?.write_permission_request as
              | WritePermissionRequestMeta
              | undefined;
            const sandboxWriteDenied = m.meta?.sandbox_write_denied as
              | { actions?: string[] }
              | undefined;
            const deniedActions = Array.isArray(sandboxWriteDenied?.actions)
              ? sandboxWriteDenied.actions.filter(
                  (a): a is string => typeof a === "string" && a.trim().length > 0
                )
              : [];
            const hasWriteDenial = Boolean(sandboxWriteDenied);
            const memberRole = normalizeAgentRoleKey(
              member?.title || (typeof m.meta?.title === "string" ? m.meta.title : "")
            );
            const resolvedSuggestedRoles: string[] = writePermReq?.role
              ? [writePermReq.role]
              : hasWriteDenial && memberRole !== "coordination" && memberRole !== "companion"
                ? [memberRole]
                : [];
            const extractAutoTitle = () =>
              writePermReq?.title?.trim() || extractMarkdownTitle(m.content, msgSummary);
            const resolvedBrief = writePermReq?.brief?.trim() || m.content;
            const canPromoteLaunch =
              !isRoomDissolved &&
              roomKind === "group" &&
              hasEligiblePipelineMember &&
              !isError &&
              !isReroute &&
              !isWorkConclusion &&
              !m.meta?.mcp_work_order_id &&
              !isLaunchedSource &&
              (Boolean(writePermReq) || hasWriteDenial);
            const isLowAutonomy =
              workAutonomyPolicy === "supervised" || workAutonomyPolicy === "per_stage";
            const isDirectActionReq =
              writePermReq?.effect_level === "action" ||
              writePermReq?.driver_id === "direct_action";

            const openStageModal = () =>
              openModal({
                type: "createWorkOrder",
                prefill: {
                  title: extractAutoTitle(),
                  brief: resolvedBrief,
                  rootWorkspaceId: roomWorkspaceId,
                  roomId,
                  sourceMsgId: m.id,
                  sourceDocIds: writePermReq?.doc_ids?.length
                    ? writePermReq.doc_ids
                    : undefined,
                  suggestedRoles:
                    resolvedSuggestedRoles.length > 0 ? resolvedSuggestedRoles : undefined,
                },
              });

            const handleQuickLaunch = async () => {
              if (isLaunching) return;
              onSetLaunchingMsgId(m.id);
              try {
                const created = await ipc.quickLaunchWorkOrder({
                  room_id: roomId,
                  source_msg_id: m.id,
                  title: extractAutoTitle(),
                  brief: resolvedBrief,
                  suggested_roles: resolvedSuggestedRoles,
                  effect_level: writePermReq?.effect_level || undefined,
                  applicant_agent_id: writePermReq?.applicant_agent_id || undefined,
                  next_role: writePermReq?.next_role || undefined,
                  doc_ids: writePermReq?.doc_ids?.length ? writePermReq.doc_ids : undefined,
                  subtasks: writePermReq?.subtasks?.length ? writePermReq.subtasks : undefined,
                  target_subdir: writePermReq?.target_subdir?.trim() || undefined,
                });
                toast(t("chat:message.quickLaunchedToast", { title: created.title }));
              } catch (e) {
                toast((e as Error).message);
              } finally {
                onSetLaunchingMsgId(null);
              }
            };

            const agentActions: MessageActionItem[] = [];
            if (isError && member && !isRoomDissolved) {
              agentActions.push({
                key: "retry",
                label: `🔄 ${t("chat:message.retryAgent")}`,
                onClick: async () => {
                  if (retryingRef.current) return;
                  retryingRef.current = true;
                  try {
                    await ipc.retryFailedMessage(roomId, m.id);
                  } catch (e) {
                    toast((e as Error).message);
                  } finally {
                    retryingRef.current = false;
                  }
                },
              });
            }
            if (!isReroute) {
              if (canOpenPeerReview) {
                agentActions.push({
                  key: "peer-review",
                  label: `🧩 ${t("chat:message.peerReviewBtn")}`,
                  onClick: async () => {
                    if (peerReviewingRef.current) return;
                    peerReviewingRef.current = true;
                    try {
                      const created = await ipc.openPeerReviewHuddle(roomId, m.id);
                      toast(t("chat:message.peerReviewOpenedToast", { title: created.name }));
                    } catch (e) {
                      toast((e as Error).message);
                    } finally {
                      peerReviewingRef.current = false;
                    }
                  },
                });
              }
              if (writtenRoomDocs.length === 0) {
                agentActions.push({
                  key: "save-doc",
                  label: `📄 ${t("chat:message.saveToProjectSpace")}`,
                  onClick: () =>
                    openModal({
                      type: "projectDoc",
                      existing: null,
                      workspaceId: roomWorkspaceId,
                      prefill: {
                        title: extractAutoTitle(),
                        category: "design",
                        summary: msgSummary,
                        content: m.content,
                        source_room_id: roomId,
                        source_room_name: roomName,
                        source_msg_id: m.id,
                        author_name: m.sender_name,
                      },
                    }),
                });
              }
              if (!isRoomDissolved && !isWorkConclusion && !canPromoteLaunch) {
                agentActions.push({
                  key: "send-work",
                  label: `🛠️ ${t("chat:message.sendToWork")}`,
                  onClick: openStageModal,
                });
              }
              if (FEATURE_FLAGS.VAULT_ENABLED) {
                agentActions.push({
                  key: "save-memory",
                  label: `💡 ${t("chat:message.saveMemory")}`,
                  onClick: () => {
                    const rootWsId = resolveRoomRootWsId();
                    openModal({
                      type: "memory",
                      existing: null,
                      prefill: {
                        title: m.content.replace(/\s+/g, " ").slice(0, 28),
                        content: m.content.slice(0, 500),
                        scope: rootWsId ? "project" : "global",
                        root_workspace_id: rootWsId,
                        agent_id: member?.id || null,
                        source_room_id: roomId,
                        source_msg_id: m.id,
                      },
                    });
                  },
                });
              }
            }
            if (!isRoomDissolved && (roomKind === "group" || roomKind === "self")) {
              agentActions.push({
                key: "mention-reply",
                label: t("chat:message.mentionReply", { name: m.sender_name }),
                onClick: () => appendToComposer(`@${m.sender_name} `),
              });
            }

            return (
              <div className="msg-chips">
                {hasWriteDenial && (
                  <span className="chip-static chip-static-warn">
                    🛡️{" "}
                    {deniedActions.length > 0
                      ? t("chat:message.readonlyWriteDeniedActions", {
                          actions: deniedActions.join("、"),
                        })
                      : t("chat:message.readonlyWriteDenied")}
                  </span>
                )}
                {canPromoteLaunch && (
                  <>
                    <button
                      type="button"
                      className="chip-btn chip-btn-launch"
                      disabled={isLaunching}
                      title={
                        writePermReq?.target_cwd
                          ? `${writePermReq.target_cwd} (${writePermReq.driver_id})`
                          : undefined
                      }
                      onClick={() => {
                        if (isLowAutonomy) openStageModal();
                        else void handleQuickLaunch();
                      }}
                    >
                      ▶{" "}
                      {hasWriteDenial
                        ? t("chat:message.escalateToSandbox")
                        : isDirectActionReq
                          ? t("chat:message.approveActionLaunch")
                          : isLowAutonomy
                            ? t("chat:message.confirmLaunchWork")
                            : writePermReq
                              ? t("chat:message.approveWriteLaunch")
                              : t("chat:message.quickLaunchWork")}
                    </button>
                    {!isLowAutonomy && !isDirectActionReq && (
                      <button
                        type="button"
                        className="chip-btn chip-btn-launch-tune"
                        disabled={isLaunching}
                        onClick={openStageModal}
                      >
                        {t("chat:message.tuneStagesBtn")}
                      </button>
                    )}
                  </>
                )}
                {huddleConclusionRoomId && huddleConclusionRoomExists && (
                  <button
                    type="button"
                    className="chip-btn chip-btn-doc"
                    onClick={() => void selectRoom(huddleConclusionRoomId)}
                  >
                    🧩 {t("chat:message.viewHuddleLog")}
                  </button>
                )}
                {nextHint && (
                  <span className="chip-static">
                    🧭 {t("chat:message.nextHintPrefix", { hint: nextHint })}
                  </span>
                )}
                {fetchedTopics.map((tid) => (
                  <button
                    key={tid}
                    type="button"
                    className="chip-btn"
                    onClick={() => openModal({ type: "topicDetail", roomId, topicId: tid })}
                  >
                    📂 {t("chat:message.fetchedTopics", { topics: `#${tid}` })}
                  </button>
                ))}
                {fetchedDocs.map((doc) => (
                  <button
                    key={`doc-${doc.id}`}
                    type="button"
                    className="chip-btn chip-btn-doc"
                    onClick={() => openProjectSpaceDrawer(doc.id)}
                  >
                    📄{" "}
                    {t("chat:message.fetchedDoc", {
                      title: doc.title ? `#${doc.id} ${doc.title}` : `#${doc.id}`,
                    })}
                  </button>
                ))}
                {fetchedRoomDocs.map((doc) => (
                  <button
                    key={`rdoc-fetch-${doc.id}`}
                    type="button"
                    className="chip-btn chip-btn-doc"
                    onClick={() => openRoomDocDock(roomId, doc.id)}
                  >
                    📝{" "}
                    {t("chat:roomDocs.fetchedChip", {
                      title: doc.title ? `#${doc.id} ${doc.title}` : `#${doc.id}`,
                    })}
                  </button>
                ))}
                {citedDocs.map((doc) => (
                  <button
                    key={`cite-${doc.id}`}
                    type="button"
                    className="chip-btn chip-btn-doc"
                    onClick={() => openProjectSpaceDrawer(doc.id)}
                  >
                    📎{" "}
                    {t("chat:message.citedDoc", {
                      title: doc.title ? `#${doc.id} ${doc.title}` : `#${doc.id}`,
                    })}
                  </button>
                ))}
                {selfUpdates.length > 0 && (
                  <span className="chip-static">
                    ✏️ {t("chat:message.selfUpdated", { items: selfUpdates.join(" · ") })}
                  </span>
                )}
                {FEATURE_FLAGS.VAULT_ENABLED &&
                  suggestedLearnings.map((item, idx) => {
                    const itemTitle = item.title.trim();
                    const itemContent = item.content.trim();
                    const matchedMem = savedMemoriesForMsg.find(
                      (mem) =>
                        mem.title.trim() === itemTitle ||
                        mem.content.trim() === itemContent ||
                        mem.evidence_refs?.some(
                          (ref) =>
                            ref.msg_id === m.id &&
                            ref.snippet.trim().length > 0 &&
                            (itemTitle.startsWith(ref.snippet.trim()) ||
                              ref.snippet.trim().startsWith(itemTitle))
                        )
                    );
                    if (matchedMem?.status === "approved") {
                      return (
                        <span
                          key={`slearn-saved-${idx}-${itemTitle}`}
                          className="chip-static chip-static-saved"
                          title={itemContent}
                        >
                          ✅ {t("chat:message.learnItemSaved", { title: itemTitle })}
                        </span>
                      );
                    }
                    if (matchedMem?.status === "pending") {
                      return (
                        <button
                          key={`slearn-pending-${idx}-${itemTitle}`}
                          type="button"
                          className="chip-btn chip-btn-learn"
                          title={t("chat:message.learnItemPendingTip")}
                          onClick={() =>
                            openProjectVault(matchedMem.root_workspace_id || resolveRoomRootWsId())
                          }
                        >
                          ⏳ {t("chat:message.learnItemPending", { title: itemTitle })}
                        </button>
                      );
                    }
                    return (
                      <button
                        key={`slearn-${idx}-${itemTitle}`}
                        type="button"
                        className="chip-btn chip-btn-learn"
                        title={t("chat:message.learnSuggestedTip", { content: itemContent })}
                        onClick={() => {
                          const rootWsId = resolveRoomRootWsId();
                          openModal({
                            type: "memory",
                            existing: null,
                            prefill: {
                              title: itemTitle,
                              content: itemContent,
                              scope: rootWsId ? "project" : "global",
                              root_workspace_id: rootWsId,
                              agent_id: member?.id || m.sender_id || null,
                              source_room_id: roomId,
                              source_msg_id: m.id,
                            },
                          });
                        }}
                      >
                        💡 {t("chat:message.learnSuggested", { title: itemTitle })}
                      </button>
                    );
                  })}
                {FEATURE_FLAGS.VAULT_ENABLED && learned.length > 0 && (
                  <span className="chip-static">
                    💡{" "}
                    {t("chat:message.learnedSaved", {
                      titles: learned.map((l) => l.title).join("、"),
                    })}
                  </span>
                )}
                {copyableText && (
                  <CopyButton
                    text={copyableText}
                    className="chip-btn chip-btn-copy"
                    iconSize={12.5}
                    iconOnly
                  />
                )}
                <MessageActionChips actions={agentActions} />
              </div>
            );
          })()}
        </div>
      </div>
    );
  }
);
MessageRow.displayName = "MessageRow";
