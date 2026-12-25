import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useAppStore } from "@/app/store";
import { useStickyAutoScroll } from "@/shared/hooks/useStickyAutoScroll";
import {
  LiveThinkingRow,
  LiveThinkingSection,
  type LiveThinkingItem,
} from "@/features/chat/LiveThinkingSection";
import { MessageRow } from "@/features/chat/MessageRow";
import type { LiveThinkingEntry, Memory, Message, Room } from "@/shared/types/domain";
import { normalizeAgentRoleKey } from "@/shared/utils/agentRoles";

const EMPTY_TRACE_STEPS: Message[] = [];
const EMPTY_LIVE_AGENTS: LiveThinkingEntry[] = [];
const EMPTY_MEMORIES: Memory[] = [];
const PROGRESSIVE_THRESHOLD = 45;
const INITIAL_RENDER_BATCH = 35;

interface MessageListProps {
  room: Room;
}

export const MessageList: React.FC<MessageListProps> = memo(({ room }) => {
  const messages = useAppStore((s) => s.messages);
  const memories = useAppStore((s) => s.memories);
  const workspaces = useAppStore((s) => s.workspaces);
  const workOrders = useAppStore((s) => s.workOrders);
  const workAutonomyPolicy = useAppStore(
    (s) => s.settings.work_autonomy_policy || "gate_start_and_deliver"
  );
  const defaultWorkspace = useAppStore((s) => s.settings.default_workspace || s.defaultWorkspace);
  const jumpTarget = useAppStore((s) => s.jumpTarget);
  const clearJumpTarget = useAppStore((s) => s.clearJumpTarget);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const liveTraces = useAppStore((s) => s.liveTraces);
  const adminRoutingByTrace = useAppStore((s) => s.adminRoutingByTrace);
  const openLocalFileDock = useAppStore((s) => s.openLocalFileDock);

  const scrollRef = useRef<HTMLDivElement>(null);
  const [highlightedMsgId, setHighlightedMsgId] = useState<number | null>(null);
  const [launchingMsgId, setLaunchingMsgId] = useState<number | null>(null);
  const [expandedRoomId, setExpandedRoomId] = useState<string>("");
  const prependAnchorRef = useRef<{ scrollHeight: number; scrollTop: number } | null>(null);

  const launchedSourceMsgIds = useMemo(() => {
    const ids = new Set<number>();
    for (const ord of workOrders) {
      if (ord.source_room_id === room.id && ord.source_msg_id !== null && ord.status !== "cancelled") {
        ids.add(ord.source_msg_id);
      }
    }
    return ids;
  }, [workOrders, room.id]);

  const memoriesBySourceMsg = useMemo(() => {
    const map = new Map<number, Memory[]>();
    const addLink = (msgId: number, mem: Memory) => {
      const list = map.get(msgId) || [];
      if (!list.some((existing) => existing.id === mem.id)) {
        list.push(mem);
        map.set(msgId, list);
      }
    };
    for (const mem of memories) {
      if (typeof mem.source_msg_id === "number" && mem.source_msg_id > 0) {
        addLink(mem.source_msg_id, mem);
      }
      if (Array.isArray(mem.evidence_refs)) {
        for (const ref of mem.evidence_refs) {
          if (typeof ref.msg_id === "number" && ref.msg_id > 0) {
            addLink(ref.msg_id, mem);
          }
        }
      }
    }
    return map;
  }, [memories]);

  const hasEligiblePipelineMember = useMemo(() => {
    const adminId = (room.admin_agent_id || "").trim();
    return room.members.some((m) => {
      if (adminId && m.id === adminId) return false;
      const rk = normalizeAgentRoleKey(m.title);
      return rk !== "coordination" && rk !== "companion";
    });
  }, [room.admin_agent_id, room.members]);

  const thinkingForRoom = useMemo(() => {
    const entries: LiveThinkingItem[] = [];
    for (const [tidStr, bucket] of Object.entries(liveTraces)) {
      const tid = Number(tidStr);
      for (const entry of Object.values(bucket)) {
        if (entry.room_id === room.id) {
          entries.push({ traceId: tid, ...entry });
        }
      }
    }
    return entries;
  }, [liveTraces, room.id]);

  const liveAgentsByTraceId = useMemo(() => {
    const map = new Map<number, LiveThinkingEntry[]>();
    for (const [tidStr, bucket] of Object.entries(liveTraces)) {
      const filtered = Object.values(bucket).filter((e) => e.room_id === room.id);
      if (filtered.length > 0) {
        map.set(Number(tidStr), filtered);
      }
    }
    return map;
  }, [liveTraces, room.id]);

  const activeAdminRouting = useMemo(() => {
    return Object.values(adminRoutingByTrace).filter((r) => r.room_id === room.id);
  }, [adminRoutingByTrace, room.id]);

  const streamSignature = useMemo(
    () =>
      thinkingForRoom
        .map((th) => {
          const lastStep = th.steps?.[th.steps.length - 1];
          return `${th.agent_id}:${th.stream_text?.length || 0}:${th.thinking_text?.length || 0}:${th.activity || ""}:${th.steps?.length || 0}:${lastStep?.id || ""}:${lastStep?.status || ""}`;
        })
        .join("|"),
    [thinkingForRoom]
  );

  const inlineThinkingByReplaceMsgId = useMemo(() => {
    const map = new Map<number, LiveThinkingItem>();
    for (const th of thinkingForRoom) {
      if (typeof th.replace_msg_id === "number" && th.replace_msg_id > 0) {
        map.set(th.replace_msg_id, th);
      }
    }
    return map;
  }, [thinkingForRoom]);

  // Build trace summaries keyed by root user msg id (skip messages currently regenerating in place
  // so RelayTraceStrip does not double-count the old failed bubble alongside its live replacement).
  const traceMap = useMemo(() => {
    const map = new Map<number, Message[]>();
    for (const m of messages) {
      if (m.sender_type !== "agent") continue;
      if (inlineThinkingByReplaceMsgId.has(m.id)) continue;
      const tid = typeof m.meta?.trace_id === "number" ? m.meta.trace_id : null;
      if (tid) {
        const list = map.get(tid) || [];
        list.push(m);
        map.set(tid, list);
      }
    }
    return map;
  }, [messages, inlineThinkingByReplaceMsgId]);

  const visibleMessages = useMemo(
    () =>
      messages.filter(
        (m) => !(m.sender_type === "system" && Boolean(m.meta?.is_admin_routing))
      ),
    [messages]
  );

  const needsProgressiveExpand =
    visibleMessages.length > PROGRESSIVE_THRESHOLD &&
    expandedRoomId !== room.id &&
    !(jumpTarget && jumpTarget.roomId === room.id);

  const displayedMessages = useMemo(
    () =>
      needsProgressiveExpand
        ? visibleMessages.slice(-INITIAL_RENDER_BATCH)
        : visibleMessages,
    [needsProgressiveExpand, visibleMessages]
  );

  const footerThinking = useMemo(() => {
    if (inlineThinkingByReplaceMsgId.size === 0) return thinkingForRoom;
    const displayedIds = new Set(displayedMessages.map((m) => m.id));
    return thinkingForRoom.filter(
      (th) =>
        !(typeof th.replace_msg_id === "number" && displayedIds.has(th.replace_msg_id))
    );
  }, [thinkingForRoom, inlineThinkingByReplaceMsgId, displayedMessages]);

  useEffect(() => {
    if (!needsProgressiveExpand) return;
    let timer = 0;
    const raf = window.requestAnimationFrame(() => {
      timer = window.setTimeout(() => {
        const el = scrollRef.current;
        if (el) {
          prependAnchorRef.current = {
            scrollHeight: el.scrollHeight,
            scrollTop: el.scrollTop,
          };
        }
        setExpandedRoomId(room.id);
      }, 16);
    });
    return () => {
      window.cancelAnimationFrame(raf);
      if (timer) window.clearTimeout(timer);
    };
  }, [needsProgressiveExpand, room.id]);

  useLayoutEffect(() => {
    const anchor = prependAnchorRef.current;
    if (!anchor) return;
    prependAnchorRef.current = null;
    const el = scrollRef.current;
    if (!el) return;
    const delta = el.scrollHeight - anchor.scrollHeight;
    if (delta > 0) {
      el.scrollTop = anchor.scrollTop + delta;
    }
  }, [displayedMessages.length]);

  useEffect(() => {
    const jt = useAppStore.getState().jumpTarget;
    if (jt && jt.roomId === room.id) return;
    const el = scrollRef.current;
    if (el) {
      el.scrollTop = el.scrollHeight;
    }
  }, [room.id, messages.length, footerThinking.length, activeAdminRouting.length]);

  useEffect(() => {
    if (!jumpTarget || jumpTarget.roomId !== room.id) return;
    const container = scrollRef.current;
    if (!container) return;
    const targetEl = container.querySelector<HTMLElement>(
      `[data-msg-id="${jumpTarget.msgId}"]`
    );
    if (!targetEl) return;

    targetEl.scrollIntoView({ behavior: "smooth", block: "center" });
    setHighlightedMsgId(jumpTarget.msgId);
    const clearJumpTimer = window.setTimeout(() => {
      clearJumpTarget();
    }, 600);
    return () => {
      window.clearTimeout(clearJumpTimer);
    };
  }, [jumpTarget, room.id, messages, clearJumpTarget]);

  useEffect(() => {
    if (highlightedMsgId === null) return;
    const timer = window.setTimeout(() => {
      setHighlightedMsgId(null);
    }, 2600);
    return () => window.clearTimeout(timer);
  }, [highlightedMsgId]);

  useStickyAutoScroll({
    containerRef: scrollRef,
    enabled: Boolean(streamSignature),
    contentKey: streamSignature,
    resetKey: room.id,
  });

  const memberById = useMemo(
    () => new Map(room.members.map((m) => [m.id, m])),
    [room.members]
  );

  const effectiveRoomCwd = useMemo(() => {
    if (room.cwd?.trim()) return room.cwd.trim();
    if (room.workspace_id) {
      const byId = new Map(workspaces.map((w) => [w.id, w]));
      let cur = byId.get(room.workspace_id);
      const seen = new Set<string>();
      while (cur && !seen.has(cur.id)) {
        seen.add(cur.id);
        if (cur.cwd?.trim()) return cur.cwd.trim();
        cur = cur.parent_id ? byId.get(cur.parent_id) : undefined;
      }
    }
    return defaultWorkspace?.trim() || "";
  }, [room.cwd, room.workspace_id, workspaces, defaultWorkspace]);

  const handleSelectFile = useCallback(
    (fp: string) => openLocalFileDock(fp, effectiveRoomCwd),
    [openLocalFileDock, effectiveRoomCwd]
  );

  const handleLocateMessage = useCallback((targetMsgId: number) => {
    const el = scrollRef.current?.querySelector(
      `[data-msg-id="${targetMsgId}"]`
    ) as HTMLElement | null;
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      setHighlightedMsgId(targetMsgId);
      window.setTimeout(() => {
        setHighlightedMsgId((cur) => (cur === targetMsgId ? null : cur));
      }, 1800);
    }
  }, []);

  const isRoomDissolved = Boolean(room.dissolved_at);

  return (
    <div className="messages-scroll" ref={scrollRef}>
      <div className="messages-inner">
        {displayedMessages.map((m) => {
          const inlineThinking = inlineThinkingByReplaceMsgId.get(m.id);
          if (inlineThinking) {
            return (
              <LiveThinkingRow
                key={m.id}
                roomId={room.id}
                dataMsgId={m.id}
                th={inlineThinking}
                member={memberById.get(inlineThinking.agent_id)}
                effectiveRoomCwd={effectiveRoomCwd}
                onSelectFile={handleSelectFile}
              />
            );
          }
          const isUser = m.sender_type === "user";
          const liveAdmin =
            isUser && adminRoutingByTrace[m.id]?.room_id === room.id
              ? adminRoutingByTrace[m.id]
              : null;
          return (
            <MessageRow
              key={m.id}
              m={m}
              roomId={room.id}
              roomName={room.name}
              roomKind={room.kind}
              roomWorkspaceId={room.workspace_id}
              isRoomDissolved={isRoomDissolved}
              member={!isUser ? memberById.get(m.sender_id) : undefined}
              isHighlighted={highlightedMsgId === m.id}
              isLaunching={launchingMsgId === m.id}
              isLaunchedSource={launchedSourceMsgIds.has(m.id)}
              hasEligiblePipelineMember={hasEligiblePipelineMember}
              workAutonomyPolicy={workAutonomyPolicy}
              uploadsDir={uploadsDir}
              effectiveRoomCwd={effectiveRoomCwd}
              traceSteps={isUser ? traceMap.get(m.id) || EMPTY_TRACE_STEPS : EMPTY_TRACE_STEPS}
              liveAgents={isUser ? liveAgentsByTraceId.get(m.id) || EMPTY_LIVE_AGENTS : EMPTY_LIVE_AGENTS}
              liveAdmin={liveAdmin}
              savedMemoriesForMsg={memoriesBySourceMsg.get(m.id) || EMPTY_MEMORIES}
              onSelectFile={handleSelectFile}
              onLocateMessage={handleLocateMessage}
              onSetLaunchingMsgId={setLaunchingMsgId}
            />
          );
        })}

        <LiveThinkingSection
          roomId={room.id}
          adminAgentId={room.admin_agent_id}
          activeAdminRouting={activeAdminRouting}
          thinkingForRoom={footerThinking}
          memberById={memberById}
          effectiveRoomCwd={effectiveRoomCwd}
          onSelectFile={handleSelectFile}
        />
      </div>
    </div>
  );
});
MessageList.displayName = "MessageList";
