import { useCallback, useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { RoomDocsTab } from "@/features/chat/RoomDocsTab";
import { RoomExperiencesTab } from "@/features/chat/RoomExperiencesTab";
import { RoomHuddlesTab } from "@/features/chat/RoomHuddlesTab";
import { RoomJournalsTab } from "@/features/chat/RoomJournalsTab";
import { RoomMilestonesTab } from "@/features/chat/RoomMilestonesTab";
import { ipc } from "@/shared/api/ipcClient";
import type {
  AgentJournal,
  Room,
  RoomDoc,
  RoomMemoryTab,
  RoomMilestone,
} from "@/shared/types/domain";
import { SlideOverDrawer } from "@/shared/ui/SlideOverDrawer";
import { isLiveHuddle } from "@/shared/utils/huddle";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

interface RoomMemoryDrawerProps {
  room: Room;
  onClose: () => void;
}

const EMPTY_ROOM_DOCS: RoomDoc[] = [];

export const RoomMemoryDrawer: React.FC<RoomMemoryDrawerProps> = ({ room, onClose }) => {
  const { t } = useTranslation(["chat", "common"]);
  const memoryDrawerTab = useAppStore((s) => s.memoryDrawerTab);
  const openMemoryDrawer = useAppStore((s) => s.openMemoryDrawer);
  const openRoomDocDock = useAppStore((s) => s.openRoomDocDock);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const setRoomDocs = useAppStore((s) => s.setRoomDocs);
  const roomDocs = useAppStore((s) => s.roomDocsByRoom[room.id] || EMPTY_ROOM_DOCS);
  const toast = useAppStore((s) => s.toast);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const memories = useAppStore((s) => s.memories);
  const memoryRevision = useAppStore((s) => s.roomMemoryRevisionByRoom[room.id] || 0);

  const [milestones, setMilestones] = useState<RoomMilestone[]>([]);
  const [journals, setJournals] = useState<AgentJournal[]>([]);
  const [loading, setLoading] = useState(false);
  const [journalTaskFilterId, setJournalTaskFilterId] = useState<string | null>(null);

  useEffect(() => {
    setJournalTaskFilterId(null);
  }, [room.id]);

  const rootWsId = useMemo(
    () => resolveRootWorkspace(workspaces, room.workspace_id)?.id || room.workspace_id || "",
    [workspaces, room.workspace_id]
  );

  const { pendingExpCount, effectiveExpCount } = useMemo(() => {
    const memberIds = new Set(room.members.map((mem) => mem.id));
    let pending = 0;
    let effective = 0;
    for (const m of memories) {
      if (m.status === "dismissed") continue;
      if (m.status === "pending") {
        if (
          (rootWsId && m.root_workspace_id === rootWsId) ||
          (m.scope === "agent" && m.agent_id && memberIds.has(m.agent_id))
        ) {
          pending += 1;
        }
      } else if (m.enabled) {
        if (
          m.scope === "global" ||
          (m.scope === "project" && rootWsId && m.root_workspace_id === rootWsId) ||
          (m.scope === "agent" && m.agent_id && memberIds.has(m.agent_id))
        ) {
          effective += 1;
        }
      }
    }
    return { pendingExpCount: pending, effectiveExpCount: effective };
  }, [memories, rootWsId, room.members]);

  const loadMemoryData = useCallback(async () => {
    setLoading(true);
    try {
      const [msList, jrnList, docList] = await Promise.all([
        ipc.listRoomMilestones(room.id),
        ipc.listRoomJournals(room.id),
        ipc.listRoomDocs(room.id),
      ]);
      setMilestones(msList);
      setJournals(jrnList);
      setRoomDocs(room.id, docList);
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setLoading(false);
    }
  }, [room.id, setRoomDocs, toast]);

  useEffect(() => {
    void loadMemoryData();
  }, [loadMemoryData, memoryRevision]);

  const handleJumpToRange = useCallback(
    (msgId: number) => {
      onClose();
      void jumpToMessage(room.id, msgId);
    },
    [jumpToMessage, onClose, room.id]
  );

  const handleOpenRoomDoc = useCallback(
    (docId: number) => {
      onClose();
      openRoomDocDock(room.id, docId);
    },
    [onClose, openRoomDocDock, room.id]
  );

  const handleViewTaskJournals = useCallback(
    (taskId: string) => {
      setJournalTaskFilterId(taskId);
      openMemoryDrawer("journals");
    },
    [openMemoryDrawer]
  );

  const isMainGroup = room.kind === "group" && !(room.parent_room_id || "").trim();
  const childHuddles = useMemo(
    () => (isMainGroup ? rooms.filter((r) => (r.parent_room_id || "").trim() === room.id) : []),
    [isMainGroup, rooms, room.id]
  );
  const hasLiveChildHuddle = useMemo(
    () => childHuddles.some(isLiveHuddle),
    [childHuddles]
  );
  const effectiveTab: RoomMemoryTab =
    !isMainGroup && memoryDrawerTab === "huddles" ? "milestones" : memoryDrawerTab;

  const hasActiveTaskRow = milestones.some((m) => m.status === "active");
  const taskCount = milestones.length + (!hasActiveTaskRow && room.active_goal?.trim() ? 1 : 0);
  const tabs: Array<{ id: RoomMemoryTab; label: string; count?: number; isPending?: boolean }> = [
    {
      id: "milestones",
      label: t("chat:memoryDrawer.tabs.milestones"),
      count: taskCount > 0 ? taskCount : undefined,
    },
    {
      id: "docs",
      label: t("chat:memoryDrawer.tabs.docs"),
      count: roomDocs.length > 0 ? roomDocs.length : undefined,
    },
    {
      id: "journals",
      label: t("chat:memoryDrawer.tabs.journals"),
      count: journals.length > 0 ? journals.length : undefined,
    },
    ...(isMainGroup
      ? [
          {
            id: "huddles" as const,
            label: t("chat:memoryDrawer.tabs.huddles"),
            count: childHuddles.length > 0 ? childHuddles.length : undefined,
            isPending: hasLiveChildHuddle,
          },
        ]
      : []),
    {
      id: "experiences",
      label: t("chat:memoryDrawer.tabs.experiences"),
      count: pendingExpCount > 0 ? pendingExpCount : effectiveExpCount > 0 ? effectiveExpCount : undefined,
      isPending: pendingExpCount > 0,
    },
  ];

  return (
    <SlideOverDrawer
      panelClassName="is-memory"
      canDismissOnEscape={() => !useAppStore.getState().activeModal}
      onClose={onClose}
    >
      <div className="drawer-header">
        <h3>{t("chat:memoryDrawer.title")}</h3>
        <button type="button" className="icon-btn" onClick={onClose}>
          ✕
        </button>
      </div>

      <div className="memory-drawer-tabs" role="tablist">
        {tabs.map((tab) => {
          const active = effectiveTab === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`memory-tab-btn ${active ? "is-active" : ""}`}
              onClick={() => openMemoryDrawer(tab.id)}
            >
              <span>{tab.label}</span>
              {tab.count !== undefined && (
                <span className={`memory-tab-count ${tab.isPending ? "is-pending" : ""}`}>
                  {tab.count}
                </span>
              )}
            </button>
          );
        })}
      </div>

      <div className="drawer-body">
        {effectiveTab === "milestones" && (
          <RoomMilestonesTab
            room={room}
            milestones={milestones}
            journals={journals}
            loading={loading}
            onRefresh={loadMemoryData}
            onJumpToRange={handleJumpToRange}
            onViewTaskJournals={handleViewTaskJournals}
          />
        )}

        {effectiveTab === "docs" && (
          <RoomDocsTab
            room={room}
            docs={roomDocs}
            loading={loading}
            onCloseDrawer={onClose}
            onJumpToMsg={handleJumpToRange}
          />
        )}

        {effectiveTab === "journals" && (
          <RoomJournalsTab
            room={room}
            milestones={milestones}
            journals={journals}
            roomDocs={roomDocs}
            loading={loading}
            taskFilterId={journalTaskFilterId}
            onSelectTaskFilter={setJournalTaskFilterId}
            onClearTaskFilter={() => setJournalTaskFilterId(null)}
            onRefresh={loadMemoryData}
            onJumpToRange={handleJumpToRange}
            onOpenRoomDoc={handleOpenRoomDoc}
          />
        )}

        {effectiveTab === "huddles" && isMainGroup && (
          <RoomHuddlesTab
            room={room}
            huddles={childHuddles}
            onCloseDrawer={onClose}
            onJumpToMsg={handleJumpToRange}
          />
        )}

        {effectiveTab === "experiences" && (
          <RoomExperiencesTab room={room} onCloseDrawer={onClose} />
        )}
      </div>
    </SlideOverDrawer>
  );
};
