import { useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import { UserAvatar } from "@/shared/ui/Avatar";
import { Modal } from "@/shared/ui/Modal";
import { readFileAsBase64 } from "@/shared/utils/media";
import { AVATAR_COLORS } from "@/shared/utils/palette";
import { isDocFolder } from "@/shared/utils/projectDocTree";
import { DEFAULT_USER_PROFILE, USER_AVATAR_EMOJIS } from "@/shared/utils/userProfile";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

interface UserProfileModalProps {
  roomId?: string;
  onClose: () => void;
}

/**
 * Self member detail modal structured identically to `MemberDetailModal`:
 * avatar + name + badge + bio card + equal-width action row ("发私聊/备忘录" &
 * "编辑资料") + inline "本群昵称 [保存]" + sync-all-rooms row + clean "关闭" footer.
 */
export const UserProfileModal: React.FC<UserProfileModalProps> = ({ roomId, onClose }) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const messages = useAppStore((s) => s.messages);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const userProfile = useAppStore((s) => s.userProfile);
  const updateUserProfile = useAppStore((s) => s.updateUserProfile);
  const openOrCreateSelfMemo = useAppStore((s) => s.openOrCreateSelfMemo);
  const toast = useAppStore((s) => s.toast);

  const effectiveRoomId = roomId || activeRoomId || "";
  const room = rooms.find((r) => r.id === effectiveRoomId) || null;
  const isSelfMemoRoom = room?.kind === "self";

  const [editingProfile, setEditingProfile] = useState(false);
  const [avatarEmoji, setAvatarEmoji] = useState(userProfile.avatarEmoji);
  const [avatarColor, setAvatarColor] = useState(userProfile.avatarColor);
  const [avatarUrl, setAvatarUrl] = useState(userProfile.avatarUrl);
  const [bio, setBio] = useState(userProfile.bio);

  const [nickname, setNickname] = useState(room?.user_nickname || "");
  const [savingNick, setSavingNick] = useState(false);
  const [syncingAll, setSyncingAll] = useState(false);

  const fileInputRef = useRef<HTMLInputElement>(null);

  const myRoomMsgCount = useMemo(() => {
    if (!room) return 0;
    return messages.filter((m) => m.room_id === room.id && m.sender_type === "user").length;
  }, [messages, room]);

  const rootDocCount = useMemo(() => {
    if (!room || isSelfMemoRoom) return projectDocs.filter((d) => !isDocFolder(d)).length;
    const rootWs = resolveRootWorkspace(workspaces, room.workspace_id);
    if (!rootWs) return 0;
    return projectDocs.filter(
      (d) => d.root_workspace_id === rootWs.id && !isDocFolder(d)
    ).length;
  }, [projectDocs, room, isSelfMemoRoom, workspaces]);

  const displayName =
    room?.user_nickname?.trim() ||
    userProfile.defaultNickname.trim() ||
    t("common:labels.meShort");

  const saveRoomNick = async () => {
    if (!room || savingNick) return;
    setSavingNick(true);
    try {
      const clean = nickname.trim();
      await ipc.updateRoom(room.id, { user_nickname: clean });
      if (clean && !userProfile.defaultNickname) {
        updateUserProfile({ defaultNickname: clean });
      }
      toast(
        clean
          ? t("chat:memberModal.nickSaved", { nick: clean })
          : t("chat:memberModal.nickCleared", { name: t("common:labels.meShort") })
      );
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingNick(false);
    }
  };

  const syncNicknameToAllRooms = async () => {
    if (syncingAll) return;
    const clean = nickname.trim() || displayName;
    setSyncingAll(true);
    try {
      updateUserProfile({ defaultNickname: clean });
      const targets = rooms.filter((r) => (r.user_nickname || "").trim() !== clean);
      for (const r of targets) {
        await ipc.updateRoom(r.id, { user_nickname: clean });
      }
      toast(t("chat:userProfileModal.syncedAllRooms", { nick: clean }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSyncingAll(false);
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
    setEditingProfile(false);
    toast(t("chat:userProfileModal.saved"));
  };

  const ime = useImeInput(() => {
    void saveRoomNick();
  });

  return (
    <Modal
      title={t("chat:memberModal.title")}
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
              : t("chat:userProfileModal.statsGlobal", { docs: rootDocCount })}
          </div>
        </div>
      </div>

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

      <div
        style={{
          display: "grid",
          gridTemplateColumns: isSelfMemoRoom ? "1fr" : "repeat(2, 1fr)",
          gap: 8,
        }}
      >
        {!isSelfMemoRoom && (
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
          className={`btn ${isSelfMemoRoom ? "btn-primary" : ""}`}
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

      {room && (
        <div className="field">
          <div className="drawer-label">
            <span>{t("chat:memberModal.nicknameLabel")}</span>
            <span className="drawer-label-hint">{t("chat:memberModal.nicknameHint")}</span>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <input
              type="text"
              style={{ flex: 1 }}
              value={nickname}
              placeholder={t("chat:drawer.myNicknamePlaceholder")}
              onChange={(e) => setNickname(e.target.value)}
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onKeyDown={ime.onKeyDown}
            />
            <button
              type="button"
              className="btn"
              disabled={savingNick}
              onClick={() => void saveRoomNick()}
            >
              {t("common:actions.save")}
            </button>
          </div>
        </div>
      )}

      {room && rooms.length > 1 && (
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
              {t("chat:userProfileModal.globalNickSection")}
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
              {t("chat:userProfileModal.globalNickHint")}
            </div>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            disabled={syncingAll}
            onClick={() => void syncNicknameToAllRooms()}
          >
            {t("chat:userProfileModal.syncAllBtn")}
          </button>
        </div>
      )}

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
