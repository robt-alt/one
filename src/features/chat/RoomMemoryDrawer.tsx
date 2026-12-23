import { useCallback, useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { RoomMilestonesTab } from "@/features/chat/RoomMilestonesTab";
import { ipc } from "@/shared/api/ipcClient";
import type { Room, RoomMemoryTab, RoomMilestone } from "@/shared/types/domain";
import { SlideOverDrawer } from "@/shared/ui/SlideOverDrawer";

interface RoomMemoryDrawerProps {
  room: Room;
  onClose: () => void;
}

export const RoomMemoryDrawer: React.FC<RoomMemoryDrawerProps> = ({ room, onClose }) => {
  const { t } = useTranslation(["chat", "common"]);
  const memoryDrawerTab = useAppStore((s) => s.memoryDrawerTab);
  const openMemoryDrawer = useAppStore((s) => s.openMemoryDrawer);
  const milestonePrefill = useAppStore((s) => s.milestonePrefill);
  const clearMilestonePrefill = useAppStore((s) => s.clearMilestonePrefill);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const toast = useAppStore((s) => s.toast);
  const memoryRevision = useAppStore((s) => s.roomMemoryRevisionByRoom[room.id] || 0);

  const [milestones, setMilestones] = useState<RoomMilestone[]>([]);
  const [loading, setLoading] = useState(false);

  const loadMilestones = useCallback(async () => {
    setLoading(true);
    try {
      const list = await ipc.listRoomMilestones(room.id);
      setMilestones(list);
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setLoading(false);
    }
  }, [room.id, toast]);

  useEffect(() => {
    void loadMilestones();
  }, [loadMilestones, memoryRevision]);

  const handleJumpToRange = useCallback(
    (msgId: number) => {
      onClose();
      void jumpToMessage(room.id, msgId);
    },
    [jumpToMessage, onClose, room.id]
  );

  const tabs: Array<{ id: RoomMemoryTab; label: string; count?: number }> = [
    {
      id: "milestones",
      label: t("chat:memoryDrawer.tabs.milestones"),
      count: milestones.length > 0 ? milestones.length : undefined,
    },
    {
      id: "journals",
      label: t("chat:memoryDrawer.tabs.journals"),
    },
    {
      id: "experiences",
      label: t("chat:memoryDrawer.tabs.experiences"),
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
          const active = memoryDrawerTab === tab.id;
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
              {tab.count !== undefined && <span className="memory-tab-count">{tab.count}</span>}
            </button>
          );
        })}
      </div>

      <div className="drawer-body">
        {memoryDrawerTab === "milestones" && (
          <RoomMilestonesTab
            room={room}
            milestones={milestones}
            loading={loading}
            prefill={milestonePrefill}
            onConsumePrefill={clearMilestonePrefill}
            onRefresh={loadMilestones}
            onJumpToRange={handleJumpToRange}
          />
        )}

        {memoryDrawerTab === "journals" && (
          <div className="memory-empty-state">
            <div className="memory-empty-title">
              {t("chat:memoryDrawer.journalsPlaceholderTitle")}
            </div>
            <div className="memory-empty-desc">
              {t("chat:memoryDrawer.journalsPlaceholderDesc")}
            </div>
          </div>
        )}

        {memoryDrawerTab === "experiences" && (
          <div className="memory-empty-state">
            <div className="memory-empty-title">
              {t("chat:memoryDrawer.experiencesPlaceholderTitle")}
            </div>
            <div className="memory-empty-desc">
              {t("chat:memoryDrawer.experiencesPlaceholderDesc")}
            </div>
          </div>
        )}
      </div>
    </SlideOverDrawer>
  );
};
