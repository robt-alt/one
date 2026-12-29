import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { RoomBlackboardView } from "@/features/chat/RoomBlackboardView";
import {
  RoomContentExplorer,
  type ExplorerTab,
} from "@/features/chat/RoomContentExplorer";
import { ipc } from "@/shared/api/ipcClient";
import type { MessageReference, Room } from "@/shared/types/domain";
import { AgentAvatar, RoomAvatar, UserAvatar } from "@/shared/ui/Avatar";
import {
  ChevronRightIcon,
  FileTextIcon,
  PlusIcon,
  SearchIcon,
} from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";
import { SlideOverDrawer } from "@/shared/ui/SlideOverDrawer";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";
import { getAgentRoleLabel, normalizeAgentRoleKey } from "@/shared/utils/agentRoles";
import { readFileAsBase64 } from "@/shared/utils/media";
import {
  getCustomRoomNickname,
  resolveEffectiveUserNickname,
} from "@/shared/utils/userProfile";

interface RoomSettingsDrawerProps {
  room: Room;
  onClose: () => void;
}

type DrawerTab = "overview" | "settings";
type DrawerSubView = null | { kind: "explorer"; tab: ExplorerTab } | { kind: "blackboard" };

const DEFAULT_VISIBLE_AGENT_ROWS = 5;

export const RoomSettingsDrawer: React.FC<RoomSettingsDrawerProps> = ({ room, onClose }) => {
  const { t } = useTranslation(["chat", "common"]);
  const agents = useAppStore((s) => s.agents);
  const messages = useAppStore((s) => s.messages);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const workOrders = useAppStore((s) => s.workOrders);
  const settings = useAppStore((s) => s.settings);
  const userProfile = useAppStore((s) => s.userProfile);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const isDissolved = Boolean(room.dissolved_at);
  const globalNickname = (
    settings?.default_user_nickname ||
    userProfile.defaultNickname ||
    ""
  ).trim();

  const [activeTab, setActiveTab] = useState<DrawerTab>("overview");
  const [subView, setSubView] = useState<DrawerSubView>(null);
  const [memberSearch, setMemberSearch] = useState("");
  const [memberSearchOpen, setMemberSearchOpen] = useState(false);
  const [membersExpanded, setMembersExpanded] = useState(false);

  const [name, setName] = useState(room.name);
  const [blackboard, setBlackboard] = useState(room.blackboard);
  const [userNickname, setUserNickname] = useState(() =>
    getCustomRoomNickname(room.user_nickname, globalNickname)
  );
  const [autoRelay, setAutoRelay] = useState(room.auto_relay);
  const [maxHops, setMaxHops] = useState(room.max_hops > 0 ? String(room.max_hops) : "");
  const [pinned, setPinned] = useState(room.pinned);
  const [adminEnabled, setAdminEnabled] = useState(room.admin_enabled);
  const [adminAgentId, setAdminAgentId] = useState(room.admin_agent_id);
  const [avatarEmoji, setAvatarEmoji] = useState(room.avatar_emoji);
  const [avatarUrl, setAvatarUrl] = useState(room.avatar_url);

  const [saveState, setSaveState] = useState<"idle" | "saving" | "saved">("idle");

  const avatarFileRef = useRef<HTMLInputElement>(null);
  const memberSearchInputRef = useRef<HTMLInputElement>(null);
  const blackboardRef = useRef<HTMLTextAreaElement>(null);
  const savedTimerRef = useRef<number | null>(null);

  useEffect(() => {
    setName(room.name);
    setBlackboard(room.blackboard);
    setUserNickname(getCustomRoomNickname(room.user_nickname, globalNickname));
    setAutoRelay(room.auto_relay);
    setMaxHops(room.max_hops > 0 ? String(room.max_hops) : "");
    setPinned(room.pinned);
    setAdminEnabled(room.admin_enabled);
    setAdminAgentId(room.admin_agent_id);
    setAvatarEmoji(room.avatar_emoji);
    setAvatarUrl(room.avatar_url);
  }, [room, globalNickname]);

  useEffect(() => {
    setActiveTab("overview");
    setSubView(null);
    setMemberSearch("");
    setMemberSearchOpen(false);
    setMembersExpanded(false);
    setSaveState("idle");
  }, [room.id]);

  useEffect(() => {
    return () => {
      if (savedTimerRef.current !== null) {
        window.clearTimeout(savedTimerRef.current);
      }
    };
  }, []);

  // Auto-size the inline blackboard textarea cleanly so short & medium notes stay balanced.
  useEffect(() => {
    if (subView !== null || activeTab !== "overview") return;
    const el = blackboardRef.current;
    if (!el) return;
    el.style.height = "auto";
    const next = Math.min(220, Math.max(96, el.scrollHeight + 2));
    el.style.height = `${next}px`;
  }, [blackboard, subView, activeTab]);

  const markSaved = useCallback(() => {
    setSaveState("saved");
    if (savedTimerRef.current !== null) {
      window.clearTimeout(savedTimerRef.current);
    }
    savedTimerRef.current = window.setTimeout(() => {
      setSaveState("idle");
    }, 1800);
  }, []);

  const persistPatch = useCallback(
    async (patch: Record<string, unknown>) => {
      if (isDissolved || Object.keys(patch).length === 0) return;
      setSaveState("saving");
      try {
        await ipc.updateRoom(room.id, patch);
        markSaved();
      } catch (e) {
        setSaveState("idle");
        toast((e as Error).message);
      }
    },
    [isDissolved, room.id, markSaved, toast]
  );

  const commitName = useCallback(() => {
    const trimmed = name.trim();
    if (!trimmed) {
      setName(room.name);
      return;
    }
    if (trimmed !== room.name) {
      void persistPatch({ name: trimmed });
    }
  }, [name, room.name, persistPatch]);

  const commitBlackboard = useCallback(() => {
    if (blackboard !== room.blackboard) {
      void persistPatch({ blackboard });
    }
  }, [blackboard, room.blackboard, persistPatch]);

  const commitNickname = useCallback(() => {
    const desired = userNickname.trim() || globalNickname;
    if (desired !== (room.user_nickname || "")) {
      void persistPatch({ user_nickname: desired });
    }
  }, [userNickname, globalNickname, room.user_nickname, persistPatch]);

  const commitMaxHops = useCallback(() => {
    const parsed = Math.max(0, Math.min(50, Math.floor(Number(maxHops || 0) || 0)));
    setMaxHops(parsed > 0 ? String(parsed) : "");
    if (parsed !== room.max_hops) {
      void persistPatch({ max_hops: parsed });
    }
  }, [maxHops, room.max_hops, persistPatch]);

  const flushPendingEdits = useCallback(() => {
    if (isDissolved) return;
    const patch: Record<string, unknown> = {};
    const trimmedName = name.trim();
    if (trimmedName && trimmedName !== room.name) {
      patch.name = trimmedName;
    }
    if (blackboard !== room.blackboard) {
      patch.blackboard = blackboard;
    }
    const desiredNick = userNickname.trim() || globalNickname;
    if (desiredNick !== (room.user_nickname || "")) {
      patch.user_nickname = desiredNick;
    }
    if (room.kind === "group") {
      const parsedHops = Math.max(0, Math.min(50, Math.floor(Number(maxHops || 0) || 0)));
      if (parsedHops !== room.max_hops) {
        patch.max_hops = parsedHops;
      }
    }
    if (Object.keys(patch).length > 0) {
      void persistPatch(patch);
    }
  }, [
    isDissolved,
    name,
    room.name,
    blackboard,
    room.blackboard,
    userNickname,
    globalNickname,
    room.user_nickname,
    room.kind,
    maxHops,
    room.max_hops,
    persistPatch,
  ]);

  const handleCloseDrawer = useCallback(() => {
    flushPendingEdits();
    onClose();
  }, [flushPendingEdits, onClose]);

  const handleUploadAvatar = async (file: File) => {
    if (isDissolved) return;
    try {
      const b64 = await readFileAsBase64(file);
      const att = await ipc.uploadFileBytes(file.name, b64, file.type);
      setAvatarEmoji("");
      setAvatarUrl(att.url);
      await persistPatch({ avatar_emoji: "", avatar_url: att.url });
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleClearAvatar = () => {
    if (isDissolved) return;
    setAvatarUrl("");
    setAvatarEmoji("");
    void persistPatch({ avatar_emoji: "", avatar_url: "" });
  };

  const quickCounts = useMemo(() => {
    const roomMsgs = messages.filter((m) => m.room_id === room.id);
    let images = 0;
    let files = 0;
    const docKeys = new Set<string>();
    for (const d of projectDocs) {
      if (d.source_room_id === room.id) docKeys.add(`doc:${d.id}`);
    }
    for (const m of roomMsgs) {
      for (const att of m.attachments || []) {
        if (att.mime.startsWith("image/")) images += 1;
        else files += 1;
      }
      const refs = Array.isArray(m.meta?.references)
        ? (m.meta.references as MessageReference[])
        : [];
      for (const r of refs) {
        if (r.kind === "doc" || r.kind === "doc_folder") {
          docKeys.add(`doc:${r.id}`);
        }
      }
      const fetched = Array.isArray(m.meta?.fetched_docs)
        ? (m.meta.fetched_docs as Array<{ id: number }>)
        : [];
      const cited = Array.isArray(m.meta?.cited_docs)
        ? (m.meta.cited_docs as Array<{ id: number }>)
        : [];
      for (const d of [...fetched, ...cited]) {
        if (d?.id) docKeys.add(`doc:${d.id}`);
      }
    }
    return { images, files, docs: docKeys.size };
  }, [messages, projectDocs, room.id]);

  const undeliveredWorkCount = useMemo(
    () =>
      workOrders.filter(
        (o) =>
          o.source_room_id === room.id &&
          o.status !== "delivered" &&
          o.status !== "cancelled"
      ).length,
    [workOrders, room.id]
  );

  const roleCounts = useMemo(() => {
    const map = new Map<string, number>();
    if (room.kind !== "group" || room.parent_room_id) return map;
    for (const m of room.members) {
      if (room.admin_agent_id && m.id === room.admin_agent_id) continue;
      const rk = normalizeAgentRoleKey(m.title);
      map.set(rk, (map.get(rk) || 0) + 1);
    }
    return map;
  }, [room.kind, room.parent_room_id, room.admin_agent_id, room.members]);

  const qMember = memberSearch.trim().toLowerCase();
  const sortedMembers = useMemo(
    () =>
      [...room.members]
        .sort((a, b) => Number(b.id === room.admin_agent_id) - Number(a.id === room.admin_agent_id))
        .filter((m) => {
          if (!qMember) return true;
          const roleText = getAgentRoleLabel(m.title, t).toLowerCase();
          return (
            m.display_name.toLowerCase().includes(qMember) ||
            m.name.toLowerCase().includes(qMember) ||
            roleText.includes(qMember)
          );
        }),
    [room.members, room.admin_agent_id, qMember, t]
  );

  const effectiveSelfName = resolveEffectiveUserNickname(
    room.user_nickname,
    globalNickname,
    t("common:labels.meShort")
  );
  const showSelfRow = !qMember || effectiveSelfName.toLowerCase().includes(qMember);
  const canCollapseMembers = !qMember && sortedMembers.length > DEFAULT_VISIBLE_AGENT_ROWS;
  const visibleMembers =
    canCollapseMembers && !membersExpanded
      ? sortedMembers.slice(0, DEFAULT_VISIBLE_AGENT_ROWS)
      : sortedMembers;

  const blackboardTitle =
    room.kind === "self"
      ? t("chat:selfMemo.pinNoteLabel")
      : room.kind === "dm"
        ? t("chat:drawer.dmBlackboard")
        : t("chat:drawer.blackboard");

  const blackboardPlaceholder =
    room.kind === "self"
      ? t("chat:selfMemo.pinNotePlaceholder")
      : t("chat:drawer.blackboardPlaceholder");

  return (
    <SlideOverDrawer
      panelClassName={
        subView?.kind === "explorer"
          ? "is-explorer"
          : subView?.kind === "blackboard"
            ? "is-blackboard"
            : "is-details-v2"
      }
      escapeEnabled={subView === null}
      canDismissOnEscape={() => {
        const { activeModal, lightboxUrl } = useAppStore.getState();
        return !activeModal && !lightboxUrl;
      }}
      onClose={handleCloseDrawer}
    >
      {subView?.kind === "explorer" ? (
        <RoomContentExplorer
          room={room}
          initialTab={subView.tab}
          onBack={() => setSubView(null)}
          onCloseDrawer={handleCloseDrawer}
        />
      ) : subView?.kind === "blackboard" ? (
        <RoomBlackboardView
          title={blackboardTitle}
          placeholder={blackboardPlaceholder}
          value={blackboard}
          saving={saveState === "saving"}
          onChange={setBlackboard}
          onSave={async () => {
            await persistPatch({ blackboard });
            setSubView(null);
          }}
          onBack={() => {
            commitBlackboard();
            setSubView(null);
          }}
          onCloseDrawer={handleCloseDrawer}
        />
      ) : (
        <>
          {/* 54px Calm Header */}
          <header className="rset-header">
            <h3 className="rset-title">{t("chat:drawer.title")}</h3>
            <div className="rset-header-right">
              {saveState !== "idle" && (
                <span className={`rset-save-pill is-${saveState}`}>
                  {saveState === "saving"
                    ? t("chat:drawer.autoSaving")
                    : t("chat:drawer.autoSaved")}
                </span>
              )}
              <button
                type="button"
                className="rset-close-btn"
                aria-label={t("common:actions.close")}
                onClick={handleCloseDrawer}
              >
                ×
              </button>
            </div>
          </header>

          {/* 40px Clean 2-Tab Bar (Overview / Settings) */}
          <nav className="rset-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "overview"}
              className={`rset-tab ${activeTab === "overview" ? "is-active" : ""}`}
              onClick={() => {
                flushPendingEdits();
                setActiveTab("overview");
              }}
            >
              {t("chat:drawer.tabOverview")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "settings"}
              className={`rset-tab ${activeTab === "settings" ? "is-active" : ""}`}
              onClick={() => {
                flushPendingEdits();
                setActiveTab("settings");
              }}
            >
              {t("chat:drawer.tabSettings")}
            </button>
          </nav>

          {/* Body */}
          <div className="rset-body">
            {activeTab === "overview" && (
              <>
                {/* 1. Compact Identity Row */}
                <section className="rset-section">
                  <div className="rset-identity-row">
                    {room.kind === "group" && !isDissolved ? (
                      <>
                        <button
                          type="button"
                          className="rset-avatar-btn"
                          title={t("chat:drawer.changeAvatarTip")}
                          onClick={() => avatarFileRef.current?.click()}
                        >
                          <RoomAvatar
                            room={{ ...room, avatar_emoji: avatarEmoji, avatar_url: avatarUrl }}
                            size="md"
                          />
                          <span className="rset-avatar-overlay" aria-hidden="true">
                            <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                              <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
                              <circle cx="12" cy="13" r="4" />
                            </svg>
                          </span>
                        </button>
                        <input
                          ref={avatarFileRef}
                          type="file"
                          accept="image/*"
                          className="hidden"
                          onChange={(e) => {
                            const f = e.target.files?.[0];
                            if (f) void handleUploadAvatar(f);
                            e.target.value = "";
                          }}
                        />
                      </>
                    ) : room.kind === "self" ? (
                      <button
                        type="button"
                        className="rset-avatar-btn"
                        title={t("chat:userProfileModal.title")}
                        onClick={() => openModal({ type: "userProfile", roomId: room.id })}
                      >
                        <RoomAvatar room={room} size="md" />
                      </button>
                    ) : (
                      <div className="rset-avatar-static">
                        <RoomAvatar room={room} size="md" />
                      </div>
                    )}

                    <div className="rset-identity-fields">
                      <div className="rset-field-head">
                        <span className="rset-micro-label">
                          {room.kind === "self"
                            ? t("chat:selfMemo.nameLabel")
                            : room.kind === "dm"
                              ? t("chat:drawer.dmName")
                              : t("chat:drawer.roomName")}
                        </span>
                        {room.kind === "group" && !isDissolved && (avatarUrl || avatarEmoji) && (
                          <button
                            type="button"
                            className="rset-text-link"
                            onClick={handleClearAvatar}
                          >
                            {t("chat:drawer.clearAvatar")}
                          </button>
                        )}
                      </div>
                      <input
                        type="text"
                        className="rset-name-input"
                        value={name}
                        disabled={isDissolved}
                        onChange={(e) => setName(e.target.value)}
                        onBlur={commitName}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.currentTarget.blur();
                          }
                        }}
                      />
                    </div>
                  </div>
                </section>

                {/* 2. Calm Member List */}
                {(room.kind === "group" || room.kind === "self") && (
                  <section className="rset-section">
                    <div className="rset-sec-head">
                      <div className="rset-sec-title-group">
                        <span className="rset-sec-title">
                          {room.kind === "self"
                            ? t("chat:selfMemo.assistantsSection")
                            : t("chat:drawer.membersTitle")}
                        </span>
                        <span className="rset-sec-count">{room.members.length + 1}</span>
                      </div>

                      <div className="rset-sec-actions">
                        {room.members.length > 0 && (
                          <button
                            type="button"
                            className={`rset-icon-btn ${memberSearchOpen ? "is-active" : ""}`}
                            title={t("chat:drawer.searchMembers")}
                            aria-label={t("chat:drawer.searchMembers")}
                            onClick={() => {
                              setMemberSearchOpen((prev) => {
                                const next = !prev;
                                if (next) {
                                  window.setTimeout(() => memberSearchInputRef.current?.focus(), 30);
                                } else {
                                  setMemberSearch("");
                                }
                                return next;
                              });
                            }}
                          >
                            <SearchIcon size={13} />
                          </button>
                        )}
                        {!isDissolved && (
                          <button
                            type="button"
                            className="rset-add-pill"
                            onClick={() => openModal({ type: "addMembers", roomId: room.id })}
                          >
                            <PlusIcon size={11.5} />
                            <span>{t("chat:drawer.addMember")}</span>
                          </button>
                        )}
                      </div>
                    </div>

                    {memberSearchOpen && (
                      <div className="rset-member-search">
                        <SearchIcon size={12.5} className="rset-member-search-ico" />
                        <input
                          ref={memberSearchInputRef}
                          type="text"
                          value={memberSearch}
                          placeholder={t("chat:drawer.searchMembers")}
                          onChange={(e) => setMemberSearch(e.target.value)}
                        />
                        {memberSearch && (
                          <button
                            type="button"
                            className="rset-search-clear"
                            aria-label={t("common:actions.clear")}
                            onClick={() => setMemberSearch("")}
                          >
                            ×
                          </button>
                        )}
                      </div>
                    )}

                    <div className="rset-member-list">
                      {showSelfRow && (
                        <button
                          type="button"
                          className="rset-member-row"
                          onClick={() => openModal({ type: "userProfile", roomId: room.id })}
                        >
                          <div className="rset-member-left">
                            <UserAvatar size="sm" />
                            <span className="rset-member-name">{effectiveSelfName}</span>
                            <span className="rset-member-role">{t("common:labels.meShort")}</span>
                          </div>
                          <ChevronRightIcon size={12} className="rset-member-chev" />
                        </button>
                      )}

                      {visibleMembers.map((m) => {
                        const isChief = room.kind === "group" && m.id === room.admin_agent_id;
                        const isRoleLead =
                          room.kind === "group" &&
                          !room.parent_room_id &&
                          !isChief &&
                          m.is_role_lead &&
                          (roleCounts.get(normalizeAgentRoleKey(m.title)) || 0) >= 2;
                        const roleText = getAgentRoleLabel(m.title, t);

                        return (
                          <button
                            key={m.id}
                            type="button"
                            className="rset-member-row"
                            onClick={() =>
                              openModal({ type: "memberDetail", roomId: room.id, agentId: m.id })
                            }
                          >
                            <div className="rset-member-left">
                              <AgentAvatar
                                emoji={m.avatar_emoji}
                                color={m.avatar_color}
                                size="sm"
                              />
                              <span className="rset-member-name">{m.display_name}</span>
                              {roleText && <span className="rset-member-role">{roleText}</span>}
                            </div>
                            <div className="rset-member-right">
                              {isChief && (
                                <span className="rset-tag is-chief">
                                  {t("chat:drawer.adminBadge")}
                                </span>
                              )}
                              {isRoleLead && (
                                <span className="rset-tag is-lead">
                                  {t("chat:drawer.roleLeadBadge")}
                                </span>
                              )}
                              <ChevronRightIcon size={12} className="rset-member-chev" />
                            </div>
                          </button>
                        );
                      })}
                    </div>

                    {canCollapseMembers && (
                      <button
                        type="button"
                        className="rset-expand-members-btn"
                        onClick={() => setMembersExpanded((v) => !v)}
                      >
                        {membersExpanded
                          ? t("chat:drawer.collapseMembers")
                          : t("chat:drawer.expandAllMembers", {
                              count: room.members.length + 1,
                            })}
                      </button>
                    )}
                  </section>
                )}

                {/* 3. Compact Chat Content Explorer */}
                <section className="rset-section">
                  <div className="rset-sec-head">
                    <span className="rset-sec-title">{t("chat:explorer.title")}</span>
                  </div>
                  <button
                    type="button"
                    className="rset-search-bar"
                    onClick={() => setSubView({ kind: "explorer", tab: "messages" })}
                  >
                    <SearchIcon size={13} />
                    <span>{t("chat:explorer.quickSearchCta")}</span>
                  </button>
                  <div className="rset-explorer-strip">
                    <button
                      type="button"
                      className="rset-stat-chip"
                      onClick={() => setSubView({ kind: "explorer", tab: "images" })}
                    >
                      <svg viewBox="0 0 24 24" width="13.5" height="13.5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <rect x="3" y="3" width="18" height="18" rx="3" />
                        <circle cx="8.5" cy="8.5" r="1.5" />
                        <polyline points="21 15 16 10 5 21" />
                      </svg>
                      <span className="rset-stat-label">{t("chat:explorer.tabImages")}</span>
                      <span className="rset-stat-num">{quickCounts.images}</span>
                    </button>
                    <button
                      type="button"
                      className="rset-stat-chip"
                      onClick={() => setSubView({ kind: "explorer", tab: "files" })}
                    >
                      <svg viewBox="0 0 24 24" width="13.5" height="13.5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                      </svg>
                      <span className="rset-stat-label">{t("chat:explorer.tabFiles")}</span>
                      <span className="rset-stat-num">{quickCounts.files}</span>
                    </button>
                    <button
                      type="button"
                      className="rset-stat-chip"
                      onClick={() => setSubView({ kind: "explorer", tab: "docs" })}
                    >
                      <FileTextIcon size={13.5} />
                      <span className="rset-stat-label">{t("chat:explorer.tabDocs")}</span>
                      <span className="rset-stat-num">{quickCounts.docs}</span>
                    </button>
                  </div>
                </section>

                {/* 4. Announcement / Blackboard */}
                <section className="rset-section is-last">
                  <div className="rset-sec-head">
                    <div className="rset-sec-title-group">
                      <span className="rset-sec-title">{blackboardTitle}</span>
                      <span className="rset-sec-hint">{t("chat:drawer.blackboardHint")}</span>
                    </div>
                    <button
                      type="button"
                      className="rset-text-link"
                      onClick={() => {
                        commitBlackboard();
                        setSubView({ kind: "blackboard" });
                      }}
                    >
                      {t("chat:drawer.expandBlackboard")} ›
                    </button>
                  </div>
                  <textarea
                    ref={blackboardRef}
                    className="rset-blackboard-textarea"
                    rows={4}
                    value={blackboard}
                    disabled={isDissolved}
                    placeholder={blackboardPlaceholder}
                    onChange={(e) => setBlackboard(e.target.value)}
                    onBlur={commitBlackboard}
                    onKeyDown={(e) => {
                      if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                        e.currentTarget.blur();
                      }
                    }}
                  />
                </section>
              </>
            )}

            {activeTab === "settings" && (
              <>
                {/* 1. Personal Preferences */}
                <section className="rset-section">
                  <div className="rset-sec-head">
                    <span className="rset-sec-title">{t("chat:drawer.personalSettings")}</span>
                  </div>

                  <div className="rset-field">
                    <div className="rset-field-head">
                      <label className="rset-field-label">{t("chat:drawer.myNickname")}</label>
                      <span className="rset-sec-hint">{t("chat:drawer.myNicknameHint")}</span>
                    </div>
                    <input
                      type="text"
                      className="rset-input"
                      value={userNickname}
                      disabled={isDissolved}
                      placeholder={
                        globalNickname
                          ? t("chat:memberModal.roomNickUseGlobalPlaceholder", {
                              name: globalNickname,
                            })
                          : t("chat:drawer.myNicknamePlaceholder")
                      }
                      onChange={(e) => setUserNickname(e.target.value)}
                      onBlur={commitNickname}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") e.currentTarget.blur();
                      }}
                    />
                  </div>

                  {!room.parent_room_id && (
                    <div className="rset-toggle-row">
                      <span className="rset-toggle-label">{t("chat:drawer.pinRoom")}</span>
                      <ToggleSwitch
                        checked={pinned}
                        disabled={isDissolved}
                        onChange={(next) => {
                          setPinned(next);
                          void persistPatch({ pinned: next });
                        }}
                      />
                    </div>
                  )}
                </section>

                {/* 2. Collaboration & Chief Rules (group rooms only; no chat_mode view switch) */}
                {room.kind === "group" && (
                  <section className="rset-section">
                    <div className="rset-sec-head">
                      <span className="rset-sec-title">{t("chat:drawer.collabAndAdmin")}</span>
                    </div>

                    <div className="rset-toggle-row">
                      <span className="rset-toggle-label">
                        {t("chat:drawer.autoRelayLabel")}
                      </span>
                      <ToggleSwitch
                        checked={autoRelay}
                        disabled={isDissolved}
                        onChange={(next) => {
                          setAutoRelay(next);
                          void persistPatch({ auto_relay: next });
                        }}
                      />
                    </div>

                    <div className="rset-inline-row">
                      <label className="rset-toggle-label">{t("chat:drawer.maxHopsLabel")}</label>
                      <input
                        type="number"
                        className="rset-input is-compact"
                        min={0}
                        max={50}
                        value={maxHops}
                        disabled={isDissolved}
                        placeholder={t("chat:drawer.unlimited")}
                        onChange={(e) => setMaxHops(e.target.value)}
                        onBlur={commitMaxHops}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") e.currentTarget.blur();
                        }}
                      />
                    </div>

                    <div className="rset-divider" />

                    <div className="rset-toggle-row">
                      <span className="rset-toggle-label">{t("chat:drawer.enableAdmin")}</span>
                      <ToggleSwitch
                        checked={adminEnabled}
                        disabled={isDissolved}
                        onChange={(next) => {
                          setAdminEnabled(next);
                          void persistPatch({ admin_enabled: next });
                        }}
                      />
                    </div>

                    <div className="rset-field">
                      <label className="rset-field-label">
                        {t("chat:drawer.adminAgentLabel")}
                      </label>
                      <Select
                        value={adminAgentId}
                        disabled={isDissolved}
                        onChange={(nextId) => {
                          setAdminAgentId(nextId);
                          void persistPatch({ admin_agent_id: nextId });
                        }}
                        options={agents.map((a) => ({
                          value: a.id,
                          label: a.name,
                          description: getAgentRoleLabel(a.title, t) || undefined,
                        }))}
                      />
                    </div>
                  </section>
                )}

                {/* 3. Danger Zone */}
                {!isDissolved && room.kind !== "self" && (
                  <section className="rset-section is-last">
                    <div className="rset-danger-card">
                      <div className="rset-danger-info">
                        <div className="rset-danger-title">{t("chat:drawer.dissolveRoom")}</div>
                        <div className="rset-danger-desc">{t("chat:drawer.dissolveHint")}</div>
                      </div>
                      <button
                        type="button"
                        className="rset-danger-btn"
                        onClick={() =>
                          openModal({
                            type: "confirm",
                            title: t("chat:drawer.dissolveRoom"),
                            message:
                              undeliveredWorkCount > 0
                                ? t("chat:drawer.dissolveConfirmWithUndelivered", {
                                    name: room.name,
                                    count: undeliveredWorkCount,
                                  })
                                : t("chat:drawer.dissolveConfirm", { name: room.name }),
                            danger: true,
                            confirmLabel: t("chat:drawer.dissolveConfirmBtn"),
                            onConfirm: async () => {
                              const res = await ipc.dissolveRoom(room.id);
                              onClose();
                              toast(
                                res.cleaned_sessions > 0
                                  ? t("chat:drawer.dissolvedWithCleanup", {
                                      count: res.cleaned_sessions,
                                    })
                                  : t("chat:drawer.dissolved")
                              );
                            },
                          })
                        }
                      >
                        {t("chat:drawer.dissolveRoom")}
                      </button>
                    </div>
                  </section>
                )}
              </>
            )}
          </div>
        </>
      )}
    </SlideOverDrawer>
  );
};
