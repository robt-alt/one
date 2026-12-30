import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  getSpaceBadgeColor,
  getSpaceDisplayName,
  getSpaceMonogram,
} from "@/features/spaces/spaceUtils";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import {
  AppsRailIcon,
  BookOpenIcon,
  ChatRailIcon,
  ContactsRailIcon,
  FileTextIcon,
  SearchIcon,
  SquarePenIcon,
  TasksRailIcon,
} from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";
import { buildWorkspacePathMap } from "@/shared/utils/workspaceTree";

interface GlobalSearchModalProps {
  onClose: () => void;
}

type SearchResultKind = "action" | "space" | "room" | "work" | "doc" | "agent" | "lesson" | "skill";

interface SearchResultItem {
  id: string;
  kind: SearchResultKind;
  title: string;
  subtitle?: string;
  meta?: string;
  onSelect: () => void;
}

interface SearchResultGroup {
  key: string;
  label: string;
  items: SearchResultItem[];
}

/**
 * Spotlight-style centered global command & search palette (`Cmd/Ctrl + K` or topbar search click).
 * Searches live across conversations, tasks, knowledge docs, agents, lessons, and skills
 * without disturbing the current sidebar or workspace layout.
 */
export const GlobalSearchModal: React.FC<GlobalSearchModalProps> = ({ onClose }) => {
  const { t } = useTranslation(["common", "chat", "work"]);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const workOrders = useAppStore((s) => s.workOrders);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const agents = useAppStore((s) => s.agents);
  const memories = useAppStore((s) => s.memories);
  const skills = useAppStore((s) => s.skills);
  const spaces = useAppStore((s) => s.spaces);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const switchSpace = useAppStore((s) => s.switchSpace);
  const toast = useAppStore((s) => s.toast);

  const selectRoom = useAppStore((s) => s.selectRoom);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const openProjectVault = useAppStore((s) => s.openProjectVault);
  const selectAgent = useAppStore((s) => s.selectAgent);
  const setTeamSubView = useAppStore((s) => s.setTeamSubView);
  const setTab = useAppStore((s) => s.setTab);
  const openModal = useAppStore((s) => s.openModal);

  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const ime = useImeInput();

  useEscapeKey(true, onClose);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const wsPathById = useMemo(() => buildWorkspacePathMap(workspaces), [workspaces]);
  const activeSpace = useMemo(
    () => spaces.find((sp) => sp.id === activeSpaceId) || spaces[0] || null,
    [spaces, activeSpaceId]
  );
  const activeSpaceName = getSpaceDisplayName(activeSpace, t("common:spaces.defaultName"));
  const activeSpaceMonogram = getSpaceMonogram(activeSpace, activeSpaceName);
  const activeSpaceColor = getSpaceBadgeColor(activeSpace);

  const groups = useMemo<SearchResultGroup[]>(() => {
    const q = query.trim().toLowerCase();
    const out: SearchResultGroup[] = [];

    if (!q) {
      out.push({
        key: "quick",
        label: t("common:search.paletteQuick"),
        items: [
          {
            id: "act:new-chief",
            kind: "action",
            title: t("common:search.paletteNewChief"),
            subtitle: t("common:search.paletteNewChiefDesc"),
            onSelect: () => {
              startNewChiefChat();
              onClose();
            },
          },
          {
            id: "act:new-task",
            kind: "action",
            title: t("common:shell.workNewTask"),
            subtitle: t("common:search.paletteNewTaskDesc"),
            onSelect: () => {
              onClose();
              openModal({ type: "createWorkOrder" });
            },
          },
        ],
      });

      const recentRooms = rooms
        .filter((r) => !r.dissolved_at && !r.parent_room_id)
        .sort((a, b) => b.updated_at - a.updated_at)
        .slice(0, 5);
      if (recentRooms.length > 0) {
        out.push({
          key: "rooms",
          label: t("common:search.paletteRecentChats"),
          items: recentRooms.map((r) => ({
            id: `room:${r.id}`,
            kind: "room",
            title: r.name,
            subtitle: wsPathById.get(r.workspace_id) || undefined,
            meta: formatTimestamp(r.updated_at),
            onSelect: () => {
              onClose();
              void selectRoom(r.id);
            },
          })),
        });
      }

      const activeOrders = workOrders
        .filter((o) => o.status !== "delivered" && o.status !== "cancelled")
        .sort((a, b) => b.updated_at - a.updated_at)
        .slice(0, 4);
      if (activeOrders.length > 0) {
        out.push({
          key: "work",
          label: t("common:search.paletteActiveTasks"),
          items: activeOrders.map((o) => ({
            id: `work:${o.id}`,
            kind: "work",
            title: o.title,
            subtitle: o.brief ? o.brief.replace(/\s+/g, " ").slice(0, 60) : undefined,
            meta: formatTimestamp(o.updated_at),
            onSelect: () => {
              onClose();
              openWorkOrderInHub(o.id);
            },
          })),
        });
      }

      return out;
    }

    const roomMatches = rooms
      .filter((r) => {
        const wsName = wsPathById.get(r.workspace_id) || "";
        const lastText = r.last_message?.content || "";
        return (
          r.name.toLowerCase().includes(q) ||
          wsName.toLowerCase().includes(q) ||
          lastText.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => Number(Boolean(a.dissolved_at)) - Number(Boolean(b.dissolved_at)) || b.updated_at - a.updated_at)
      .slice(0, 6);
    if (roomMatches.length > 0) {
      out.push({
        key: "rooms",
        label: t("common:nav.messages"),
        items: roomMatches.map((r) => ({
          id: `room:${r.id}`,
          kind: "room",
          title: r.name,
          subtitle:
            wsPathById.get(r.workspace_id) ||
            (r.last_message?.content ? r.last_message.content.replace(/\s+/g, " ").slice(0, 64) : undefined),
          meta: formatTimestamp(r.updated_at),
          onSelect: () => {
            onClose();
            void selectRoom(r.id);
          },
        })),
      });
    }

    const workMatches = workOrders
      .filter(
        (o) =>
          o.title.toLowerCase().includes(q) ||
          (o.brief || "").toLowerCase().includes(q)
      )
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 5);
    if (workMatches.length > 0) {
      out.push({
        key: "work",
        label: t("common:nav.work"),
        items: workMatches.map((o) => ({
          id: `work:${o.id}`,
          kind: "work",
          title: o.title,
          subtitle: o.brief ? o.brief.replace(/\s+/g, " ").slice(0, 60) : undefined,
          meta: formatTimestamp(o.updated_at),
          onSelect: () => {
            onClose();
            openWorkOrderInHub(o.id);
          },
        })),
      });
    }

    const docMatches = projectDocs
      .filter(
        (d) =>
          d.node_type !== "folder" &&
          (d.title.toLowerCase().includes(q) || (d.summary || "").toLowerCase().includes(q))
      )
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 5);
    if (docMatches.length > 0) {
      out.push({
        key: "docs",
        label: t("common:shell.knowledgeSpaces"),
        items: docMatches.map((d) => ({
          id: `doc:${d.id}`,
          kind: "doc",
          title: d.title,
          subtitle: wsPathById.get(d.root_workspace_id) || d.summary || undefined,
          meta: formatTimestamp(d.updated_at),
          onSelect: () => {
            onClose();
            openProjectSpace(d.root_workspace_id, d.id);
          },
        })),
      });
    }

    const agentMatches = agents
      .filter(
        (a) =>
          a.name.toLowerCase().includes(q) ||
          (a.title || "").toLowerCase().includes(q) ||
          (a.provider || "").toLowerCase().includes(q)
      )
      .slice(0, 5);
    if (agentMatches.length > 0) {
      out.push({
        key: "agents",
        label: t("common:nav.contacts"),
        items: agentMatches.map((a) => ({
          id: `agent:${a.id}`,
          kind: "agent",
          title: a.name,
          subtitle: a.title || a.provider,
          meta: a.provider,
          onSelect: () => {
            onClose();
            setTab("contacts");
            setTeamSubView("allAgents");
            selectAgent(a.id);
          },
        })),
      });
    }

    const lessonMatches = memories
      .filter(
        (m) =>
          m.status !== "dismissed" &&
          (m.title.toLowerCase().includes(q) || m.content.toLowerCase().includes(q))
      )
      .slice(0, 4);
    const skillMatches = skills
      .filter(
        (s) =>
          s.name.toLowerCase().includes(q) ||
          (s.description || "").toLowerCase().includes(q)
      )
      .slice(0, 4);

    if (lessonMatches.length > 0 || skillMatches.length > 0) {
      out.push({
        key: "knowledge",
        label: t("common:search.paletteLessonsAndSkills"),
        items: [
          ...lessonMatches.map((m) => ({
            id: `mem:${m.id}`,
            kind: "lesson" as const,
            title: m.title,
            subtitle: m.content.replace(/\s+/g, " ").slice(0, 64),
            meta: t("common:shell.knowledgeExperiences"),
            onSelect: () => {
              onClose();
              openProjectVault(m.root_workspace_id || null);
            },
          })),
          ...skillMatches.map((sk) => ({
            id: `skill:${sk.id}`,
            kind: "skill" as const,
            title: sk.name,
            subtitle: sk.description || undefined,
            meta: t("common:nav.apps"),
            onSelect: () => {
              onClose();
              setTab("apps");
            },
          })),
        ],
      });
    }

    const spaceMatches = spaces
      .filter((sp) => {
        if (sp.id === activeSpaceId) return false;
        const displayName = getSpaceDisplayName(sp, t("common:spaces.defaultName"));
        return (
          displayName.toLowerCase().includes(q) ||
          (sp.description || "").toLowerCase().includes(q)
        );
      })
      .slice(0, 4);
    if (spaceMatches.length > 0) {
      out.push({
        key: "spaces",
        label: t("common:spaces.switcherTitle"),
        items: spaceMatches.map((sp) => {
          const displayName = getSpaceDisplayName(sp, t("common:spaces.defaultName"));
          return {
            id: `space:${sp.id}`,
            kind: "space" as const,
            title: displayName,
            subtitle: sp.description || t("common:spaces.switchToSpaceHint"),
            meta: t("common:spaces.switchShortMeta"),
            onSelect: () => {
              onClose();
              void switchSpace(sp.id)
                .then(() => toast(t("common:spaces.switchedToast", { name: displayName })))
                .catch((e) => toast((e as Error).message));
            },
          };
        }),
      });
    }

    return out;
  }, [
    query,
    rooms,
    workOrders,
    projectDocs,
    agents,
    memories,
    skills,
    spaces,
    activeSpaceId,
    wsPathById,
    t,
    onClose,
    selectRoom,
    startNewChiefChat,
    openWorkOrderInHub,
    openProjectSpace,
    openProjectVault,
    selectAgent,
    setTeamSubView,
    setTab,
    openModal,
    switchSpace,
    toast,
  ]);

  const flatItems = useMemo(() => groups.flatMap((g) => g.items), [groups]);

  useEffect(() => {
    setActiveIdx(0);
  }, [query]);

  useEffect(() => {
    const activeEl = listRef.current?.querySelector<HTMLElement>(".gsearch-item.is-active");
    activeEl?.scrollIntoView({ block: "nearest" });
  }, [activeIdx]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (ime.isComposingEvent(e)) return;
    if (flatItems.length === 0) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIdx((idx) => (idx + 1) % flatItems.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIdx((idx) => (idx - 1 + flatItems.length) % flatItems.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      flatItems[activeIdx]?.onSelect();
    }
  };

  const renderIcon = (kind: SearchResultKind) => {
    switch (kind) {
      case "action":
        return <SquarePenIcon size={14} />;
      case "space":
        return <AppsRailIcon size={14} />;
      case "room":
        return <ChatRailIcon size={14} />;
      case "work":
        return <TasksRailIcon size={14} />;
      case "doc":
        return <FileTextIcon size={14} />;
      case "agent":
        return <ContactsRailIcon size={14} />;
      case "lesson":
        return <BookOpenIcon size={14} />;
      case "skill":
        return <AppsRailIcon size={14} />;
    }
  };

  let runningIdx = 0;

  return (
    <div
      className="modal-backdrop gsearch-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("common:shell.globalSearch")}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-card gsearch-modal">
        <div className="gsearch-input-row">
          <SearchIcon size={15} className="gsearch-icon" />
          <input
            ref={inputRef}
            type="text"
            className="gsearch-input"
            value={query}
            placeholder={t("common:shell.globalSearchPlaceholder")}
            onChange={(e) => setQuery(e.target.value)}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
            onKeyDown={handleKeyDown}
          />
          {query && (
            <button
              type="button"
              className="gsearch-clear-btn"
              aria-label={t("common:actions.clear")}
              onClick={() => {
                setQuery("");
                inputRef.current?.focus();
              }}
            >
              ×
            </button>
          )}
          {spaces.length > 1 && (
            <span className="gsearch-space-pill" title={activeSpaceName}>
              <span
                className="gsearch-space-dot"
                style={{ backgroundColor: activeSpaceColor }}
                aria-hidden="true"
              >
                {activeSpaceMonogram}
              </span>
              <span className="gsearch-space-label">{activeSpaceName}</span>
            </span>
          )}
          <span className="gsearch-esc-hint">ESC</span>
        </div>

        <div className="gsearch-results" ref={listRef}>
          {flatItems.length === 0 ? (
            <div className="gsearch-empty">{t("common:search.emptyMatch")}</div>
          ) : (
            groups.map((group) => (
              <div key={group.key} className="gsearch-group">
                <div className="gsearch-group-label">{group.label}</div>
                {group.items.map((item) => {
                  const idx = runningIdx++;
                  const isActive = idx === activeIdx;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      className={`gsearch-item ${isActive ? "is-active" : ""}`}
                      onMouseEnter={() => setActiveIdx(idx)}
                      onClick={item.onSelect}
                    >
                      <span className="gsearch-item-icon" aria-hidden="true">
                        {renderIcon(item.kind)}
                      </span>
                      <span className="gsearch-item-text">
                        <span className="gsearch-item-title">{item.title}</span>
                        {item.subtitle && (
                          <span className="gsearch-item-sub">{item.subtitle}</span>
                        )}
                      </span>
                      {item.meta && <span className="gsearch-item-meta">{item.meta}</span>}
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>

        <div className="gsearch-footer">
          <span>{t("common:search.paletteHintNav")}</span>
        </div>
      </div>
    </div>
  );
};
