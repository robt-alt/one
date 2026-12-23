import type React from "react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { Agent, Room } from "@/shared/types/domain";
import { RoomAvatar } from "@/shared/ui/Avatar";
import { buildWorkspacePathMap } from "@/shared/utils/workspaceTree";

const DEFAULT_VISIBLE_ROOMS = 6;

interface AgentRoomsSectionProps {
  agent: Agent;
  rooms: Room[];
}

export const AgentRoomsSection: React.FC<AgentRoomsSectionProps> = ({ agent, rooms }) => {
  const { t } = useTranslation(["contacts"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const setTab = useAppStore((s) => s.setTab);

  const [query, setQuery] = useState("");
  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    setQuery("");
    setExpanded(false);
  }, [agent.id]);

  const wsNameById = useMemo(() => buildWorkspacePathMap(workspaces), [workspaces]);

  const sortedRooms = useMemo(
    () =>
      [...rooms].sort((a, b) => {
        if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
        return (b.updated_at || 0) - (a.updated_at || 0);
      }),
    [rooms]
  );

  const trimmedQuery = query.trim().toLowerCase();
  const filteredRooms = useMemo(() => {
    if (!trimmedQuery) return sortedRooms;
    return sortedRooms.filter((r) => {
      const wsName = r.workspace_id ? wsNameById.get(r.workspace_id) || "" : "";
      const mem = r.members.find((m) => m.id === agent.id);
      const sid = mem?.session?.provider_session_id || "";
      return (
        r.name.toLowerCase().includes(trimmedQuery) ||
        wsName.toLowerCase().includes(trimmedQuery) ||
        sid.toLowerCase().includes(trimmedQuery)
      );
    });
  }, [sortedRooms, trimmedQuery, wsNameById, agent.id]);

  const showFilter = rooms.length > DEFAULT_VISIBLE_ROOMS;
  const isFiltering = trimmedQuery.length > 0;
  const canToggleExpand = !isFiltering && filteredRooms.length > DEFAULT_VISIBLE_ROOMS;
  const visibleRooms =
    expanded || isFiltering ? filteredRooms : filteredRooms.slice(0, DEFAULT_VISIBLE_ROOMS);
  const hiddenCount = filteredRooms.length - visibleRooms.length;
  const scrollable = (expanded || isFiltering) && visibleRooms.length > DEFAULT_VISIBLE_ROOMS;

  return (
    <div className="detail-card">
      <div className="section-head contact-rooms-head">
        <h3>{t("contacts:sections.rooms", { count: rooms.length })}</h3>
        {showFilter && (
          <input
            type="text"
            className="contact-rooms-filter"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("contacts:sections.roomsFilterPlaceholder")}
          />
        )}
      </div>

      {rooms.length === 0 ? (
        <div className="empty-inline">{t("contacts:sections.noRooms")}</div>
      ) : filteredRooms.length === 0 ? (
        <div className="empty-inline">{t("contacts:sections.roomsNoMatch")}</div>
      ) : (
        <>
          <div className={`contact-rooms-grid ${scrollable ? "scrollable" : ""}`}>
            {visibleRooms.map((r) => {
              const mem = r.members.find((m) => m.id === agent.id);
              const sid = mem?.session?.provider_session_id;
              const wsName = r.workspace_id ? wsNameById.get(r.workspace_id) : "";
              const kindLabel =
                r.kind === "dm"
                  ? t("contacts:sections.roomKindDm")
                  : t("contacts:sections.roomKindGroup");
              const sessionText = sid
                ? t("contacts:sections.sessionTurns", {
                    sid: sid.slice(0, 8),
                    turns: mem?.session?.turn_count || 0,
                  })
                : t("contacts:sections.sessionEmpty");

              return (
                <button
                  key={r.id}
                  type="button"
                  className="contact-room-row"
                  title={r.name}
                  onClick={() => {
                    setTab("messages");
                    void selectRoom(r.id);
                  }}
                >
                  <div className="contact-room-avatar">
                    <RoomAvatar room={r} />
                  </div>
                  <div className="contact-room-main">
                    <div className="contact-room-top">
                      <span className="contact-room-name">{r.name}</span>
                      <span className={`contact-room-kind ${r.kind === "dm" ? "dm" : "group"}`}>
                        {kindLabel}
                      </span>
                    </div>
                    <div className="contact-room-meta">
                      {wsName && <span className="contact-room-ws">{wsName}</span>}
                      <span className="contact-room-session">{sessionText}</span>
                    </div>
                  </div>
                  <span className="contact-room-arrow" aria-hidden="true">
                    ›
                  </span>
                </button>
              );
            })}
          </div>

          {canToggleExpand && (
            <button
              type="button"
              className="contact-rooms-toggle"
              onClick={() => setExpanded((prev) => !prev)}
            >
              {expanded
                ? t("contacts:sections.roomsCollapse")
                : t("contacts:sections.roomsExpand", { count: hiddenCount })}
            </button>
          )}
        </>
      )}
    </div>
  );
};
