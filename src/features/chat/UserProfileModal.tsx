import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { CloudUserSessionInfo } from "@/shared/types/domain";
import { useImeInput } from "@/shared/hooks/useImeInput";
import { UserAvatar } from "@/shared/ui/Avatar";
import { Modal } from "@/shared/ui/Modal";
import { readFileAsBase64 } from "@/shared/utils/media";
import { AVATAR_COLORS } from "@/shared/utils/palette";
import { isDocFolder, isDocPublished } from "@/shared/utils/projectDocTree";
import {
  DEFAULT_USER_PROFILE,
  USER_AVATAR_EMOJIS,
  getCustomRoomNickname,
  resolveEffectiveUserNickname,
} from "@/shared/utils/userProfile";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

interface UserProfileModalProps {
  roomId?: string;
  openDevices?: boolean;
  onClose: () => void;
}

/**
 * Self profile modal with two clear scopes:
 * - Global mode (`roomId` omitted, opened from top-left rail avatar): edits global default
 *   nickname (syncing to active chats without a custom per-room nickname), avatar, and bio.
 * - Room mode (`roomId` explicitly provided, opened from a chat message or room drawer):
 *   edits only this room's nickname override without mutating the global default.
 */
export const UserProfileModal: React.FC<UserProfileModalProps> = ({
  roomId,
  openDevices = false,
  onClose,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const messages = useAppStore((s) => s.messages);
  const settings = useAppStore((s) => s.settings);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const setCloudAuth = useAppStore((s) => s.setCloudAuth);
  const cloudLogout = useAppStore((s) => s.cloudLogout);
  const openModal = useAppStore((s) => s.openModal);
  const openCloudLogin = useAppStore((s) => s.openCloudLogin);
  const userProfile = useAppStore((s) => s.userProfile);
  const updateUserProfile = useAppStore((s) => s.updateUserProfile);
  const openOrCreateSelfMemo = useAppStore((s) => s.openOrCreateSelfMemo);
  const toast = useAppStore((s) => s.toast);

  const room = roomId ? rooms.find((r) => r.id === roomId) || null : null;
  const isRoomScoped = Boolean(room);
  const isSelfMemoRoom = room?.kind === "self";
  const globalNickname = (
    settings?.default_user_nickname ||
    userProfile.defaultNickname ||
    ""
  ).trim();

  const [editingProfile, setEditingProfile] = useState(false);
  const [avatarEmoji, setAvatarEmoji] = useState(userProfile.avatarEmoji);
  const [avatarColor, setAvatarColor] = useState(userProfile.avatarColor);
  const [avatarUrl, setAvatarUrl] = useState(userProfile.avatarUrl);
  const [bio, setBio] = useState(userProfile.bio);

  const [nickname, setNickname] = useState(() =>
    room ? getCustomRoomNickname(room.user_nickname, globalNickname) : globalNickname
  );
  const [savingNick, setSavingNick] = useState(false);
  const [devicesOpen, setDevicesOpen] = useState(false);
  const [devicesLoading, setDevicesLoading] = useState(false);
  const [cloudSessions, setCloudSessions] = useState<CloudUserSessionInfo[]>([]);
  const [revokingSid, setRevokingSid] = useState<string | null>(null);

  const isCloudSignedIn = cloudAuth.mode === "signed_in" && Boolean(cloudAuth.user);

  useEffect(() => {
    if (!openDevices || !isCloudSignedIn) return;
    setDevicesOpen(true);
    setDevicesLoading(true);
    void ipc
      .listCloudSessions()
      .then((list) => setCloudSessions(list))
      .catch((e) => toast((e as Error).message))
      .finally(() => setDevicesLoading(false));
  }, [openDevices, isCloudSignedIn, toast]);

  const handleToggleDevices = async () => {
    if (devicesOpen) {
      setDevicesOpen(false);
      return;
    }
    setDevicesOpen(true);
    setDevicesLoading(true);
    try {
      const list = await ipc.listCloudSessions();
      setCloudSessions(list);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setDevicesLoading(false);
    }
  };

  const handleRevokeSession = async (sid: string) => {
    setRevokingSid(sid);
    try {
      const nextAuth = await ipc.revokeCloudSession(sid);
      setCloudAuth(nextAuth);
      if (nextAuth.mode !== "signed_in") {
        setDevicesOpen(false);
        setCloudSessions([]);
        toast(t("common:cloudAuth.signedOutToast"));
      } else {
        setCloudSessions((cur) => cur.filter((s) => s.id !== sid));
        toast(t("common:cloudAuth.deviceRevokedToast"));
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setRevokingSid(null);
    }
  };

  const handleRequestSignOut = () => {
    openModal({
      type: "confirm",
      title: t("common:cloudAuth.signOutConfirmTitle"),
      message: t("common:cloudAuth.signOutConfirmDesc"),
      confirmLabel: t("common:cloudAuth.signOutBtn"),
      danger: true,
      onConfirm: async () => {
        await cloudLogout();
        toast(t("common:cloudAuth.signedOutToast"));
      },
    });
  };

  const fileInputRef = useRef<HTMLInputElement>(null);

  const activeRoomCount = useMemo(
    () => rooms.filter((r) => !r.dissolved_at).length,
    [rooms]
  );

  const myRoomMsgCount = useMemo(() => {
    if (!room) return 0;
    return messages.filter((m) => m.room_id === room.id && m.sender_type === "user").length;
  }, [messages, room]);

  const rootDocCount = useMemo(() => {
    if (!room || isSelfMemoRoom) {
      return projectDocs.filter((d) => !isDocFolder(d) && isDocPublished(d)).length;
    }
    const rootWs = resolveRootWorkspace(workspaces, room.workspace_id);
    if (!rootWs) return 0;
    return projectDocs.filter(
      (d) => d.root_workspace_id === rootWs.id && !isDocFolder(d) && isDocPublished(d)
    ).length;
  }, [projectDocs, room, isSelfMemoRoom, workspaces]);

  const fallbackMe = t("common:labels.meShort");
  const displayName = room
    ? resolveEffectiveUserNickname(room.user_nickname, globalNickname, fallbackMe)
    : globalNickname || fallbackMe;

  const saveGlobalNick = async () => {
    if (savingNick) return;
    setSavingNick(true);
    try {
      const clean = nickname.trim();
      const res = await ipc.setDefaultUserNickname(clean);
      updateUserProfile({ defaultNickname: res.nickname });
      if (isCloudSignedIn && clean) {
        void ipc
          .updateCloudProfile({ display_name: clean })
          .then((nextAuth) => setCloudAuth(nextAuth))
          .catch(() => {});
      }
      if (res.nickname) {
        toast(
          res.synced_rooms > 0
            ? t("chat:userProfileModal.globalNickSavedSynced", {
                nick: res.nickname,
                count: res.synced_rooms,
              })
            : t("chat:userProfileModal.globalNickSaved", { nick: res.nickname })
        );
      } else {
        toast(
          res.synced_rooms > 0
            ? t("chat:userProfileModal.globalNickClearedSynced", {
                name: fallbackMe,
                count: res.synced_rooms,
              })
            : t("chat:userProfileModal.globalNickCleared", { name: fallbackMe })
        );
      }
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingNick(false);
    }
  };

  const saveRoomNick = async () => {
    if (!room || savingNick) return;
    setSavingNick(true);
    try {
      const clean = nickname.trim();
      const effectiveRoomNick = clean || globalNickname;
      await ipc.updateRoom(room.id, { user_nickname: effectiveRoomNick });
      if (clean) {
        toast(t("chat:memberModal.nickSaved", { nick: clean }));
      } else if (globalNickname) {
        toast(t("chat:memberModal.nickRestoredGlobal", { name: globalNickname }));
      } else {
        toast(t("chat:memberModal.nickCleared", { name: fallbackMe }));
      }
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingNick(false);
    }
  };

  const saveNickname = () => {
    if (isRoomScoped) {
      void saveRoomNick();
    } else {
      void saveGlobalNick();
    }
  };

  const handleUploadAvatar = async (file: File) => {
    try {
      const b64 = await readFileAsBase64(file);
      const att = await ipc.uploadFileBytes(file.name, b64, file.type);
      setAvatarUrl(att.url);
      setAvatarEmoji("");
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const saveProfileEdits = () => {
    updateUserProfile({
      avatarEmoji,
      avatarColor,
      avatarUrl,
      bio: bio.trim(),
    });
    void ipc.updateSettings({ user_avatar_url: avatarUrl }).catch(() => {});
    setEditingProfile(false);
    toast(t("chat:userProfileModal.saved"));
  };

  const ime = useImeInput(() => {
    saveNickname();
  });

  const nicknamePlaceholder = isRoomScoped
    ? globalNickname
      ? t("chat:memberModal.roomNickUseGlobalPlaceholder", { name: globalNickname })
      : t("chat:drawer.myNicknamePlaceholder")
    : t("chat:userProfileModal.globalNickPlaceholder", { name: fallbackMe });

  return (
    <Modal
      title={isRoomScoped ? t("chat:memberModal.title") : t("chat:userProfileModal.title")}
      size="compact"
      onClose={onClose}
      footer={
        <button type="button" className="btn" onClick={onClose}>
          {t("common:actions.close")}
        </button>
      }
    >
      <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
        <UserAvatar
          size="lg"
          override={editingProfile ? { avatarEmoji, avatarColor, avatarUrl } : undefined}
        />
        <div style={{ minWidth: 0, flex: 1 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <strong style={{ fontSize: 15.5 }}>{displayName}</strong>
            <span className="badge provider">{t("chat:userProfileModal.selfBadge")}</span>
          </div>
          <div style={{ fontSize: 12.5, color: "var(--text-sub)", marginTop: 4 }}>
            {room
              ? t("chat:userProfileModal.statsInRoom", {
                  msgs: myRoomMsgCount,
                  docs: rootDocCount,
                })
              : t("chat:userProfileModal.statsGlobal", {
                  rooms: activeRoomCount,
                  docs: rootDocCount,
                })}
          </div>
        </div>
      </div>

      {!isRoomScoped && (
        <div className="cauth-account-card">
          <div className="cauth-account-head">
            <span className="cauth-account-status">
              <span
                className={`cauth-dot ${isCloudSignedIn ? "is-ok" : "is-local"}`}
                aria-hidden="true"
              />
              <span>
                {isCloudSignedIn
                  ? t("common:cloudAuth.signedInBadge")
                  : t("common:cloudAuth.localModeBadge")}
              </span>
            </span>
            {isCloudSignedIn ? (
              <div className="cauth-account-actions">
                <button
                  type="button"
                  className="btn"
                  style={{ height: 28, padding: "0 10px", fontSize: 12 }}
                  onClick={() => void handleToggleDevices()}
                >
                  {t("common:cloudAuth.devicesBtn")}
                </button>
                <button
                  type="button"
                  className="btn"
                  style={{
                    height: 28,
                    padding: "0 10px",
                    fontSize: 12,
                    color: "var(--danger)",
                  }}
                  onClick={handleRequestSignOut}
                >
                  {t("common:cloudAuth.signOutBtn")}
                </button>
              </div>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                style={{ height: 28, padding: "0 12px", fontSize: 12 }}
                onClick={() => openCloudLogin()}
              >
                {t("common:cloudAuth.signInBtn")}
              </button>
            )}
          </div>

          {isCloudSignedIn && cloudAuth.user ? (
            <div className="cauth-account-meta">
              <strong>{cloudAuth.user.email}</strong>
              <span>{cloudAuth.server_url}</span>
            </div>
          ) : (
            <div className="cauth-account-meta">
              <span>{t("common:cloudAuth.accountLocalDesc")}</span>
            </div>
          )}

          {isCloudSignedIn && devicesOpen && (
            <div className="cauth-session-list">
              {devicesLoading ? (
                <span className="cauth-privacy-note">
                  {t("common:cloudAuth.devicesLoading")}
                </span>
              ) : (
                cloudSessions.map((sess) => (
                  <div key={sess.id} className="cauth-session-row">
                    <span>
                      <span className="cauth-session-name">{sess.device_name}</span>
                      {sess.device_os ? ` · ${sess.device_os}` : ""}
                      {sess.is_current ? ` (${t("common:cloudAuth.currentDeviceTag")})` : ""}
                    </span>
                    <button
                      type="button"
                      className="cauth-text-btn"
                      disabled={revokingSid === sess.id}
                      onClick={() => void handleRevokeSession(sess.id)}
                    >
                      {t("common:cloudAuth.revokeDeviceBtn")}
                    </button>
                  </div>
                ))
              )}
            </div>
          )}
        </div>
      )}

      {!editingProfile && (
        <div
          style={{
            background: "var(--bg-side)",
            border: "1px solid var(--border)",
            borderRadius: 10,
            padding: "10px 12px",
            fontSize: 12.5,
            lineHeight: 1.55,
            color: userProfile.bio ? "var(--text-sub)" : "var(--text-muted)",
          }}
        >
          {userProfile.bio || t("chat:userProfileModal.bioEmpty")}
        </div>
      )}

      <div
        style={{
          display: "grid",
          gridTemplateColumns: isRoomScoped && !isSelfMemoRoom ? "repeat(2, 1fr)" : "1fr",
          gap: 8,
        }}
      >
        {isRoomScoped && !isSelfMemoRoom && (
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void openOrCreateSelfMemo()}
          >
            {t("chat:memberModal.startDm")}
          </button>
        )}
        <button
          type="button"
          className={`btn ${!isRoomScoped || isSelfMemoRoom ? "btn-primary" : ""}`}
          onClick={() => {
            if (!editingProfile) {
              setAvatarEmoji(userProfile.avatarEmoji);
              setAvatarColor(userProfile.avatarColor);
              setAvatarUrl(userProfile.avatarUrl);
              setBio(userProfile.bio);
            }
            setEditingProfile((v) => !v);
          }}
        >
          {editingProfile
            ? t("chat:userProfileModal.closeEdit")
            : t("chat:userProfileModal.editProfile")}
        </button>
      </div>

      {editingProfile && (
        <div
          style={{
            background: "var(--bg-side)",
            border: "1px solid var(--border)",
            borderRadius: 10,
            padding: "12px",
            display: "flex",
            flexDirection: "column",
            gap: 10,
          }}
        >
          <div className="drawer-label">
            <span>{t("chat:userProfileModal.avatarLabel")}</span>
            <div style={{ display: "inline-flex", gap: 6 }}>
              <input
                ref={fileInputRef}
                type="file"
                accept="image/*"
                style={{ display: "none" }}
                onChange={(e) => {
                  const file = e.target.files?.[0];
                  if (file) void handleUploadAvatar(file);
                  e.target.value = "";
                }}
              />
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => fileInputRef.current?.click()}
              >
                {t("chat:drawer.uploadAvatar")}
              </button>
              {(avatarUrl || avatarEmoji || avatarColor !== DEFAULT_USER_PROFILE.avatarColor) && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setAvatarUrl("");
                    setAvatarEmoji("");
                    setAvatarColor(DEFAULT_USER_PROFILE.avatarColor);
                  }}
                >
                  {t("chat:userProfileModal.resetAvatar")}
                </button>
              )}
            </div>
          </div>

          <div className="emoji-grid">
            {USER_AVATAR_EMOJIS.map((em) => {
              const isDefaultMe = em === "我";
              const active =
                !avatarUrl &&
                (isDefaultMe ? avatarEmoji === "" || avatarEmoji === "我" : avatarEmoji === em);
              return (
                <button
                  key={em}
                  type="button"
                  className={`emoji-choice ${active ? "active" : ""}`}
                  onClick={() => {
                    setAvatarUrl("");
                    setAvatarEmoji(isDefaultMe ? "" : em);
                  }}
                >
                  {isDefaultMe ? t("common:labels.meShort") : em}
                </button>
              );
            })}
          </div>

          <div className="swatch-row">
            {AVATAR_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                className={`swatch ${avatarColor === c ? "active" : ""}`}
                style={{ backgroundColor: c }}
                onClick={() => setAvatarColor(c)}
              />
            ))}
          </div>

          <div className="field">
            <div className="drawer-label">
              <span>{t("chat:userProfileModal.bioLabel")}</span>
            </div>
            <input
              type="text"
              value={bio}
              placeholder={t("chat:userProfileModal.bioPlaceholder")}
              onChange={(e) => setBio(e.target.value)}
            />
          </div>

          <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => setEditingProfile(false)}
            >
              {t("common:actions.cancel")}
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={saveProfileEdits}
            >
              {t("common:actions.save")}
            </button>
          </div>
        </div>
      )}

      <div className="field">
        <div className="drawer-label">
          <span>
            {isRoomScoped
              ? t("chat:memberModal.nicknameLabel")
              : t("chat:userProfileModal.globalNickLabel")}
          </span>
          <span className="drawer-label-hint">
            {isRoomScoped
              ? t("chat:memberModal.nicknameHint")
              : t("chat:userProfileModal.globalNickHintShort")}
          </span>
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <input
            type="text"
            style={{ flex: 1 }}
            value={nickname}
            placeholder={nicknamePlaceholder}
            onChange={(e) => setNickname(e.target.value)}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
            onKeyDown={ime.onKeyDown}
          />
          <button
            type="button"
            className="btn"
            disabled={savingNick}
            onClick={saveNickname}
          >
            {t("common:actions.save")}
          </button>
        </div>
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          paddingTop: 8,
          borderTop: "1px solid var(--border)",
        }}
      >
        <div>
          <div style={{ fontSize: 13, fontWeight: 600 }}>
            {t("chat:selfMemo.badge")}
          </div>
          <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
            {t("chat:userProfileModal.memoRowHint")}
          </div>
        </div>
        {isSelfMemoRoom ? (
          <span className="badge primary">{t("chat:userProfileModal.inMemoNow")}</span>
        ) : (
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void openOrCreateSelfMemo()}
          >
            {t("chat:userProfileModal.openSelfMemo")}
          </button>
        )}
      </div>
    </Modal>
  );
};
