import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Room } from "@/shared/types/domain";
import { ChatRailIcon } from "@/shared/ui/Icons";
import {
  getAgentRoleLabel,
  getAgentRoleShortLabel,
  normalizeAgentRoleKey,
} from "@/shared/utils/agentRoles";
import { formatTimestamp } from "@/shared/utils/formatters";
import { getHuddleStatus, isLiveHuddle, sortHuddles } from "@/shared/utils/huddle";

type HuddleFilter = "all" | "live" | "concluded" | "terminated";

interface RoomHuddlesTabProps {
  room: Room;
  huddles: Room[];
  onCloseDrawer: () => void;
  onJumpToMsg: (msgId: number) => void;
}

/**
 * Main-group Role Huddle archive & live index inside the Group Digest ("群纪要") drawer.
 * Keeps the left sidebar clean (live huddles only) while preserving full search, filtering,
 * one-click jump into archived discussions, main-group card locating, and archive cleanup.
 */
export const RoomHuddlesTab: React.FC<RoomHuddlesTabProps> = ({
  room,
  huddles,
  onCloseDrawer,
  onJumpToMsg,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<HuddleFilter>("all");

  const sorted = useMemo(() => sortHuddles(huddles), [huddles]);

  const counts = useMemo(() => {
    let live = 0;
    let concluded = 0;
    let terminated = 0;
    for (const h of sorted) {
      const st = getHuddleStatus(h);
      if (isLiveHuddle(h)) live += 1;
      else if (st === "terminated") terminated += 1;
      else concluded += 1;
    }
    return { live, concluded, terminated };
  }, [sorted]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return sorted.filter((h) => {
      const st = getHuddleStatus(h);
      if (statusFilter === "live" && !isLiveHuddle(h)) return false;
      if (statusFilter === "concluded" && (isLiveHuddle(h) || st !== "concluded")) return false;
      if (statusFilter === "terminated" && st !== "terminated") return false;
      if (!q) return true;
      const roleKey = h.huddle_role_key ? normalizeAgentRoleKey(h.huddle_role_key) : null;
      const roleShort = roleKey ? getAgentRoleShortLabel(roleKey, t).toLowerCase() : "";
      const roleFull = roleKey ? getAgentRoleLabel(roleKey, t).toLowerCase() : "";
      const memberText = h.members
        .map((m) => `${m.room_nickname || m.display_name || m.name} ${m.provider}`)
        .join(" ")
        .toLowerCase();
      return (
        h.name.toLowerCase().includes(q) ||
        roleShort.includes(q) ||
        roleFull.includes(q) ||
        memberText.includes(q)
      );
    });
  }, [sorted, statusFilter, query, t]);

  const nonZeroBuckets =
    Number(counts.live > 0) + Number(counts.concluded > 0) + Number(counts.terminated > 0);

  const handleOpenHuddle = (huddleId: string) => {
    onCloseDrawer();
    void selectRoom(huddleId);
  };

  const handleDeleteArchive = (h: Room) => {
    openModal({
      type: "confirm",
      title: t("chat:memoryDrawer.huddles.deleteTitle"),
      message: t("chat:memoryDrawer.huddles.deleteConfirm", { name: h.name }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        try {
          await ipc.deleteRoom(h.id);
          toast(t("chat:memoryDrawer.huddles.deletedToast", { name: h.name }));
        } catch (err) {
          toast((err as Error).message);
        }
      },
    });
  };

  return (
    <div className="memory-tab-body room-huddles-tab">
      {sorted.length > 0 && (
        <div className="room-huddles-intro">{t("chat:memoryDrawer.huddles.sidebarHint")}</div>
      )}

      {sorted.length > 0 && (sorted.length > 3 || nonZeroBuckets > 1) && (
        <div className="room-huddles-controls">
          {sorted.length > 3 && (
            <input
              type="text"
              className="room-docs-search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("chat:memoryDrawer.huddles.searchPlaceholder")}
            />
          )}
          {nonZeroBuckets > 1 && (
            <div className="room-huddles-filters" role="group">
              {(
                [
                  { id: "all" as const, label: t("chat:memoryDrawer.huddles.filterAll"), count: sorted.length },
                  ...(counts.live > 0
                    ? [
                        {
                          id: "live" as const,
                          label: t("chat:memoryDrawer.huddles.filterLive"),
                          count: counts.live,
                        },
                      ]
                    : []),
                  ...(counts.concluded > 0
                    ? [
                        {
                          id: "concluded" as const,
                          label: t("chat:huddle.statusConcluded"),
                          count: counts.concluded,
                        },
                      ]
                    : []),
                  ...(counts.terminated > 0
                    ? [
                        {
                          id: "terminated" as const,
                          label: t("chat:huddle.statusTerminated"),
                          count: counts.terminated,
                        },
                      ]
                    : []),
                ]
              ).map((item) => (
                <button
                  key={item.id}
                  type="button"
                  className={`room-huddles-filter-chip ${statusFilter === item.id ? "is-active" : ""}`}
                  onClick={() => setStatusFilter(item.id)}
                >
                  <span>{item.label}</span>
                  <span className="room-huddles-filter-count">{item.count}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {sorted.length === 0 ? (
        <div className="room-docs-empty">
          <div className="room-docs-empty-icon" aria-hidden="true">
            <ChatRailIcon size={20} />
          </div>
          <div className="room-docs-empty-title">{t("chat:memoryDrawer.huddles.emptyTitle")}</div>
          <div className="room-docs-empty-sub">{t("chat:memoryDrawer.huddles.emptySub")}</div>
        </div>
      ) : filtered.length === 0 ? (
        <div className="room-docs-empty">
          <div className="room-docs-empty-title">{t("chat:memoryDrawer.huddles.emptyFilterTitle")}</div>
          <div className="room-docs-empty-sub">{t("chat:memoryDrawer.huddles.emptyFilterSub")}</div>
        </div>
      ) : (
        <div className="room-huddles-list">
          {filtered.map((h) => {
            const status = getHuddleStatus(h);
            const live = isLiveHuddle(h);
            const hasRole = Boolean(h.huddle_role_key?.trim());
            const roleKey = hasRole ? normalizeAgentRoleKey(h.huddle_role_key) : null;
            const roleShort = roleKey ? getAgentRoleShortLabel(roleKey, t) : "";
            const roleFull = roleKey ? getAgentRoleLabel(roleKey, t) : "";
            const statusLabel =
              status === "awaiting_human"
                ? t("chat:huddle.statusAwaitingHuman")
                : status === "terminated"
                  ? t("chat:huddle.statusTerminated")
                  : status === "concluded"
                    ? t("chat:huddle.statusConcluded")
                    : t("chat:huddle.statusActive");
            const ctaLabel =
              status === "awaiting_human"
                ? t("chat:huddle.enterDecide")
                : live
                  ? t("chat:huddle.enterWatch")
                  : t("chat:huddle.viewArchive");
            const timeLabel = formatTimestamp(h.dissolved_at || h.updated_at || h.created_at);

            return (
              <div key={h.id} className={`room-huddle-item is-${status}`}>
                <div className="room-huddle-item-head">
                  <div className="room-huddle-item-title-row">
                    <span className={`huddle-status-dot is-${status}`} aria-hidden="true" />
                    {roleShort && roleKey && (
                      <span
                        className={`ws-huddle-role is-role-${roleKey}`}
                        title={roleFull || undefined}
                      >
                        {roleShort}
                      </span>
                    )}
                    <span className="room-huddle-item-title" title={h.name}>
                      {h.name}
                    </span>
                  </div>
                  <div className="room-huddle-item-right">
                    <span className={`ws-huddle-pill is-${status}`}>{statusLabel}</span>
                  </div>
                </div>

                <div className="room-huddle-item-meta">
                  <div className="room-huddle-item-members">
                    {h.members.map((m) => {
                      const isLead = m.id === h.huddle_lead_agent_id;
                      const name = m.room_nickname?.trim() || m.display_name || m.name;
                      return (
                        <span
                          key={m.id}
                          className={`room-huddle-member-chip ${isLead ? "is-lead" : ""}`}
                        >
                          {isLead ? "★ " : ""}
                          {name}
                          {m.provider ? <small>{m.provider}</small> : null}
                        </span>
                      );
                    })}
                  </div>
                  {timeLabel && <span className="room-huddle-item-time">{timeLabel}</span>}
                </div>

                <div className="room-huddle-item-actions">
                  <button
                    type="button"
                    className={`btn btn-sm ${live ? "btn-primary" : ""}`}
                    onClick={() => handleOpenHuddle(h.id)}
                  >
                    {ctaLabel} →
                  </button>
                  {typeof h.parent_msg_id === "number" && h.parent_msg_id > 0 && !room.dissolved_at && (
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      onClick={() => onJumpToMsg(h.parent_msg_id!)}
                    >
                      {t("chat:memoryDrawer.huddles.locateInMain")}
                    </button>
                  )}
                  {!live && (
                    <button
                      type="button"
                      className="btn btn-sm btn-danger-ghost room-huddle-delete-btn"
                      onClick={() => handleDeleteArchive(h)}
                    >
                      {t("common:actions.delete")}
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
