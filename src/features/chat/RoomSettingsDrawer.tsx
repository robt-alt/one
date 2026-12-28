import { useEffect, useMemo, useRef, useState } from "react";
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
import { Select } from "@/shared/ui/Select";
import { SlideOverDrawer } from "@/shared/ui/SlideOverDrawer";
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

  const globalNickname = (
    settings?.default_user_nickname ||
    userProfile.defaultNickname ||
    ""
  ).trim();

  type DrawerSubView = null | { kind: "explorer"; tab: ExplorerTab } | { kind: "blackboard" };

  const [subView, setSubView] = useState<DrawerSubView>(null);
  const [memberSearch, setMemberSearch] = useState("");
  const [memberSearchOpen, setMemberSearchOpen] = useState(false);
  const [name, setName] = useState(room.name);
  const [blackboard, setBlackboard] = useState(room.blackboard);
  const [userNickname, setUserNickname] = useState(() =>
    getCustomRoomNickname(room.user_nickname, globalNickname)
  );
  const [autoRelay, setAutoRelay] = useState(room.auto_relay);
  const [chatMode, setChatMode] = useState<"chief" | "group">(
    room.chat_mode === "chief" ? "chief" : "group"
  );
  const [maxHops, setMaxHops] = useState(room.max_hops > 0 ? String(room.max_hops) : "");
  const [pinned, setPinned] = useState(room.pinned);
  const [adminEnabled, setAdminEnabled] = useState(room.admin_enabled);
  const [adminAgentId, setAdminAgentId] = useState(room.admin_agent_id);
  const [avatarEmoji, setAvatarEmoji] = useState(room.avatar_emoji);
  const [avatarUrl, setAvatarUrl] = useState(room.avatar_url);
  const [saving, setSaving] = useState(false);

  const avatarFileRef = useRef<HTMLInputElement>(null);
  const memberSearchInputRef = useRef<HTMLInputElement>(null);
  const blackboardRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    setName(room.name);
    setBlackboard(room.blackboard);
    setUserNickname(getCustomRoomNickname(room.user_nickname, globalNickname));
    setAutoRelay(room.auto_relay);
    setChatMode(room.chat_mode === "chief" ? "chief" : "group");
    setMaxHops(room.max_hops > 0 ? String(room.max_hops) : "");
    setPinned(room.pinned);
    setAdminEnabled(room.admin_enabled);
    setAdminAgentId(room.admin_agent_id);
    setAvatarEmoji(room.avatar_emoji);
    setAvatarUrl(room.avatar_url);
  }, [room, globalNickname]);

  useEffect(() => {
    setSubView(null);
    setMemberSearch("");
    setMemberSearchOpen(false);
  }, [room.id]);

  // Auto-size the inline blackboard textarea cleanly so default & medium announcements never clip.
  useEffect(() => {
    if (subView !== null) return;
    const el = blackboardRef.current;
    if (!el) return;
    el.style.height = "auto";
    const next = Math.min(280, Math.max(136, el.scrollHeight + 2));
    el.style.height = `${next}px`;
  }, [blackboard, subView]);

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

  const sortedMembers = [...room.members]
    .sort((a, b) => Number(b.id === room.admin_agent_id) - Number(a.id === room.admin_agent_id))
    .filter((m) => {
      const q = memberSearch.trim().toLowerCase();
      if (!q) return true;
      return m.display_name.toLowerCase().includes(q) || m.name.toLowerCase().includes(q);
    });

  const handleSave = async () => {
    setSaving(true);
    try {
      await ipc.updateRoom(room.id, {
        name: name.trim() || room.name,
        blackboard,
        user_nickname: userNickname.trim() || globalNickname,
        auto_relay: autoRelay,
        max_hops: Math.max(0, Number(maxHops || 0)),
        pinned,
        admin_enabled: adminEnabled,
        admin_agent_id: adminAgentId,
        chat_mode: chatMode,
        avatar_emoji: avatarEmoji,
        avatar_url: avatarUrl,
      });
      toast(t("chat:drawer.saved"));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleUploadAvatar = async (file: File) => {
    try {
      const b64 = await readFileAsBase64(file);
      const att = await ipc.uploadFileBytes(file.name, b64, file.type);
      setAvatarEmoji("");
      setAvatarUrl(att.url);
    } catch (e) {
      toast((e as Error).message);
    }
  };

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
            : ""
      }
      escapeEnabled={subView === null}
      canDismissOnEscape={() => {
        const { activeModal, lightboxUrl } = useAppStore.getState();
        return !activeModal && !lightboxUrl;
      }}
      onClose={onClose}
    >
        {subView?.kind === "explorer" ? (
          <RoomContentExplorer
            room={room}
            initialTab={subView.tab}
            onBack={() => setSubView(null)}
            onCloseDrawer={onClose}
          />
        ) : subView?.kind === "blackboard" ? (
          <RoomBlackboardView
            title={blackboardTitle}
            placeholder={blackboardPlaceholder}
            value={blackboard}
            saving={saving}
            onChange={setBlackboard}
            onSave={handleSave}
            onBack={() => setSubView(null)}
            onCloseDrawer={onClose}
          />
        ) : (
          <>
        <div className="drawer-header">
          <h3>{t("chat:drawer.title")}</h3>
          <button type="button" className="icon-only-btn" onClick={onClose}>
            ✕
          </button>
        </div>

        <div className="drawer-body">
          {/* 1. 会话名片：头像 + 名称同行收口 */}
          <div className="drawer-block">
            <div className="drawer-identity-row">
              {room.kind === "group" ? (
                <>
                  <button
                    type="button"
                    className="drawer-avatar-picker"
                    title={t("chat:drawer.changeAvatarTip")}
                    onClick={() => avatarFileRef.current?.click()}
                  >
                    <RoomAvatar
                      room={{ ...room, avatar_emoji: avatarEmoji, avatar_url: avatarUrl }}
                      size="lg"
                    />
                    <span className="drawer-avatar-overlay" aria-hidden="true">
                      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                        <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
                        <circle cx="12" cy="13" r="4" />
                      </svg>
                    </span>
                    <span className="drawer-avatar-cam-dot" aria-hidden="true">
                      <svg viewBox="0 0 24 24" width="10" height="10" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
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
                  className="drawer-avatar-static is-clickable"
                  title={t("chat:userProfileModal.title")}
                  onClick={() => openModal({ type: "userProfile", roomId: room.id })}
                >
                  <RoomAvatar room={room} size="lg" />
                </button>
              ) : (
                <div className="drawer-avatar-static">
                  <RoomAvatar room={room} size="lg" />
                </div>
              )}

              <div className="drawer-identity-main">
                <div className="drawer-label">
                  <span>
                    {room.kind === "self"
                      ? t("chat:selfMemo.nameLabel")
                      : room.kind === "dm"
                        ? t("chat:drawer.dmName")
                        : t("chat:drawer.roomName")}
                  </span>
                  {room.kind === "group" && (avatarUrl || avatarEmoji) && (
                    <button
                      type="button"
                      className="drawer-text-action"
                      onClick={() => {
                        setAvatarUrl("");
                        setAvatarEmoji("");
                      }}
                    >
                      {t("chat:drawer.clearAvatar")}
                    </button>
                  )}
                </div>
                <div className="field">
                  <input type="text" value={name} onChange={(e) => setName(e.target.value)} />
                </div>
              </div>
            </div>
          </div>

          {/* 2. 群成员 / 备忘录助手 */}
          {(room.kind === "group" || room.kind === "self") && (
            <div className="drawer-block">
              <div className="drawer-label">
                <span>
                  {room.kind === "self"
                    ? t("chat:selfMemo.assistantsSection")
                    : t("chat:drawer.membersTitle")}
                </span>
                <div className="drawer-label-right">
                  <span className="drawer-label-hint">
                    {room.kind === "self"
                      ? t("chat:selfMemo.mentionOnlyHint")
                      : t("chat:drawer.membersCount", { count: room.members.length + 1 })}
                  </span>
                  {room.members.length > 0 && room.members.length < 7 && (
                    <button
                      type="button"
                      className={`drawer-mini-icon-btn ${memberSearchOpen ? "active" : ""}`}
                      title={t("chat:drawer.searchMembers")}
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
                      <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round">
                        <circle cx="11" cy="11" r="7" />
                        <line x1="21" y1="21" x2="16.65" y2="16.65" />
                      </svg>
                    </button>
                  )}
                </div>
              </div>
              {(room.members.length >= 7 || memberSearchOpen) && (
                <div className="field">
                  <input
                    ref={memberSearchInputRef}
                    type="text"
                    value={memberSearch}
                    placeholder={t("chat:drawer.searchMembers")}
                    onChange={(e) => setMemberSearch(e.target.value)}
                  />
                </div>
              )}
              <div className="member-grid">
                <button
                  type="button"
                  className="member-tile"
                  onClick={() => openModal({ type: "userProfile", roomId: room.id })}
                >
                  <div className="member-tile-avatar">
                    <UserAvatar />
                  </div>
                  <span className="member-tile-name">
                    {resolveEffectiveUserNickname(
                      room.user_nickname,
                      globalNickname,
                      t("common:labels.meShort")
                    )}
                  </span>
                </button>
                {sortedMembers.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    className="member-tile"
                    onClick={() => openModal({ type: "memberDetail", roomId: room.id, agentId: m.id })}
                  >
                    <div className="member-tile-avatar">
                      <AgentAvatar emoji={m.avatar_emoji} color={m.avatar_color} />
                      {room.kind === "group" && m.id === room.admin_agent_id && (
                        <span className="admin-corner-badge">{t("chat:drawer.adminBadge")}</span>
                      )}
                      {room.kind === "group" &&
                        !room.parent_room_id &&
                        m.id !== room.admin_agent_id &&
                        m.is_role_lead &&
                        (roleCounts.get(normalizeAgentRoleKey(m.title)) || 0) >= 2 && (
                          <span className="role-lead-corner-badge">
                            {t("chat:drawer.roleLeadBadge")}
                          </span>
                        )}
                    </div>
                    <span className="member-tile-name">{m.display_name}</span>
                  </button>
                ))}
                {!room.dissolved_at && (
                  <button
                    type="button"
                    className="member-tile"
                    onClick={() => openModal({ type: "addMembers", roomId: room.id })}
                  >
                    <div className="member-add-box">＋</div>
                    <span className="member-tile-name">{t("chat:drawer.addMember")}</span>
                  </button>
                )}
              </div>
            </div>
          )}

          {/* 3. 查找聊天内容 */}
          <div className="drawer-block">
            <div className="drawer-label">
              <span>{t("chat:explorer.title")}</span>
            </div>
            <button
              type="button"
              className="drawer-search-trigger"
              onClick={() => setSubView({ kind: "explorer", tab: "messages" })}
            >
              <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <circle cx="11" cy="11" r="7" />
                <line x1="21" y1="21" x2="16.65" y2="16.65" />
              </svg>
              <span>{t("chat:explorer.quickSearchCta")}</span>
            </button>
            <div className="drawer-explorer-grid">
              <button
                type="button"
                className="drawer-explorer-tile"
                onClick={() => setSubView({ kind: "explorer", tab: "images" })}
              >
                <span className="drawer-explorer-badge is-images" aria-hidden="true">
                  <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                    <rect x="3" y="3" width="18" height="18" rx="3" />
                    <circle cx="8.5" cy="8.5" r="1.5" />
                    <polyline points="21 15 16 10 5 21" />
                  </svg>
                </span>
                <span className="drawer-explorer-name">{t("chat:explorer.tabImages")}</span>
                <span className="drawer-explorer-count">{quickCounts.images}</span>
              </button>
              <button
                type="button"
                className="drawer-explorer-tile"
                onClick={() => setSubView({ kind: "explorer", tab: "files" })}
              >
                <span className="drawer-explorer-badge is-files" aria-hidden="true">
                  <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                  </svg>
                </span>
                <span className="drawer-explorer-name">{t("chat:explorer.tabFiles")}</span>
                <span className="drawer-explorer-count">{quickCounts.files}</span>
              </button>
              <button
                type="button"
                className="drawer-explorer-tile"
                onClick={() => setSubView({ kind: "explorer", tab: "docs" })}
              >
                <span className="drawer-explorer-badge is-docs" aria-hidden="true">
                  <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
                    <polyline points="14 2 14 8 20 8" />
                    <line x1="8" y1="13" x2="16" y2="13" />
                    <line x1="8" y1="17" x2="13" y2="17" />
                  </svg>
                </span>
                <span className="drawer-explorer-name">{t("chat:explorer.tabDocs")}</span>
                <span className="drawer-explorer-count">{quickCounts.docs}</span>
              </button>
            </div>
          </div>

          {/* 4. 群公告 / 置顶说明 / 会话备忘 */}
          <div className="drawer-block">
            <div className="drawer-label">
              <span>{blackboardTitle}</span>
              <div className="drawer-label-right">
                <span className="drawer-label-hint">{t("chat:drawer.blackboardHint")}</span>
                <button
                  type="button"
                  className="drawer-expand-btn"
                  onClick={() => setSubView({ kind: "blackboard" })}
                >
                  <svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <polyline points="15 3 21 3 21 9" />
                    <polyline points="9 21 3 21 3 15" />
                    <line x1="21" y1="3" x2="14" y2="10" />
                    <line x1="3" y1="21" x2="10" y2="14" />
                  </svg>
                  <span>{t("chat:drawer.expandBlackboard")}</span>
                </button>
              </div>
            </div>
            <div className="field">
              <textarea
                ref={blackboardRef}
                className="drawer-blackboard-input"
                rows={6}
                value={blackboard}
                placeholder={blackboardPlaceholder}
                onChange={(e) => setBlackboard(e.target.value)}
              />
            </div>
          </div>

          {/* 5. 个人设置（本群昵称 + 置顶本会话） */}
          <div className="drawer-block">
            <div className="drawer-label">
              <span>{t("chat:drawer.personalSettings")}</span>
            </div>
            <div className="field">
              <div className="drawer-sub-label">
                <span>{t("chat:drawer.myNickname")}</span>
                <span className="drawer-label-hint">{t("chat:drawer.myNicknameHint")}</span>
              </div>
              <input
                type="text"
                value={userNickname}
                placeholder={
                  globalNickname
                    ? t("chat:memberModal.roomNickUseGlobalPlaceholder", {
                        name: globalNickname,
                      })
                    : t("chat:drawer.myNicknamePlaceholder")
                }
                onChange={(e) => setUserNickname(e.target.value)}
              />
            </div>
            {!room.parent_room_id && (
              <label className="inline-check">
                <input type="checkbox" checked={pinned} onChange={(e) => setPinned(e.target.checked)} />
                <span>{t("chat:drawer.pinRoom")}</span>
              </label>
            )}
          </div>

          {/* 6. 协作与群管（仅群聊） */}
          {room.kind === "group" && (
            <div className="drawer-block">
              <div className="drawer-label">{t("chat:drawer.collabAndAdmin")}</div>
              {!room.parent_room_id && (
                <div className="field">
                  <label className="field-label-text">{t("chat:chief.modeLabel")}</label>
                  <Select
                    value={chatMode}
                    onChange={(v) => setChatMode(v === "chief" ? "chief" : "group")}
                    options={[
                      { value: "chief", label: t("chat:chief.modeChiefOption") },
                      { value: "group", label: t("chat:chief.modeGroupOption") },
                    ]}
                  />
                </div>
              )}
              <label className="inline-check">
                <input
                  type="checkbox"
                  checked={autoRelay}
                  onChange={(e) => setAutoRelay(e.target.checked)}
                />
                <span>{t("chat:drawer.autoRelayLabel")}</span>
              </label>
              <div className="field">
                <label className="field-label-text">{t("chat:drawer.maxHopsLabel")}</label>
                <input
                  type="number"
                  min={0}
                  max={50}
                  value={maxHops}
                  placeholder={t("chat:drawer.unlimited")}
                  onChange={(e) => setMaxHops(e.target.value)}
                />
              </div>
              <div className="drawer-sub-divider" />
              <label className="inline-check">
                <input
                  type="checkbox"
                  checked={adminEnabled}
                  onChange={(e) => setAdminEnabled(e.target.checked)}
                />
                <span>{t("chat:drawer.enableAdmin")}</span>
              </label>
              <div className="field">
                <label className="field-label-text">{t("chat:drawer.adminAgentLabel")}</label>
                <Select
                  value={adminAgentId}
                  onChange={setAdminAgentId}
                  options={agents.map((a) => ({
                    value: a.id,
                    label: a.name,
                    description: getAgentRoleLabel(a.title, t) || undefined,
                  }))}
                />
              </div>
            </div>
          )}
        </div>

        <div className="drawer-footer">
          {!room.dissolved_at && room.kind !== "self" && (
            <button
              type="button"
              className="btn btn-danger-ghost btn-footer-left"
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
                        ? t("chat:drawer.dissolvedWithCleanup", { count: res.cleaned_sessions })
                        : t("chat:drawer.dissolved")
                    );
                  },
                })
              }
            >
              {t("chat:drawer.dissolveRoom")}
            </button>
          )}
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.close")}
          </button>
          {!room.dissolved_at && (
            <button
              type="button"
              className="btn btn-primary"
              disabled={saving}
              onClick={() => void handleSave()}
            >
              {t("common:actions.save")}
            </button>
          )}
        </div>
          </>
        )}
    </SlideOverDrawer>
  );
};
