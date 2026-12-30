import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { Agent, Room } from "@/shared/types/domain";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";
import type { UserProfile } from "@/shared/utils/userProfile";

interface AgentAvatarProps {
  emoji?: string;
  color?: string;
  size?: "sm" | "md" | "lg";
}

export const AgentAvatar: React.FC<AgentAvatarProps> = ({
  emoji = "🤖",
  color = "#1456f0",
  size = "md",
}) => {
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const sizeCls = size === "md" ? "" : size;
  if (isAvatarImageUrl(emoji)) {
    const src = resolveMediaSrc(emoji, uploadsDir);
    return (
      <div className={`avatar ${sizeCls}`} style={{ backgroundColor: "#ebedf0" }}>
        <img className="avatar-img" src={src} alt="" />
      </div>
    );
  }
  return (
    <div className={`avatar ${sizeCls}`} style={{ backgroundColor: color || "#1456f0" }}>
      {emoji || "🤖"}
    </div>
  );
};

interface UserAvatarProps {
  size?: "sm" | "md" | "lg";
  override?: Partial<UserProfile>;
}

export const UserAvatar: React.FC<UserAvatarProps> = ({ size = "md", override }) => {
  const { t } = useTranslation("common");
  const profile = useAppStore((s) => s.userProfile);
  const uploadsDir = useAppStore((s) => s.uploadsDir);

  const avatarUrl = override?.avatarUrl !== undefined ? override.avatarUrl : profile.avatarUrl;
  const avatarEmoji =
    override?.avatarEmoji !== undefined ? override.avatarEmoji : profile.avatarEmoji;
  const avatarColor =
    override?.avatarColor !== undefined ? override.avatarColor : profile.avatarColor;
  const sizeCls = size === "md" ? "" : size;

  if (avatarUrl) {
    const src = resolveMediaSrc(avatarUrl, uploadsDir);
    return (
      <div className={`avatar is-user ${sizeCls}`} style={{ backgroundColor: "#ebedf0" }}>
        <img className="avatar-img" src={src} alt="" />
      </div>
    );
  }

  return (
    <div
      className={`avatar is-user ${sizeCls}`}
      style={{ backgroundColor: avatarColor || "#111318" }}
    >
      {avatarEmoji || t("labels.meShort")}
    </div>
  );
};

interface RoomAvatarProps {
  room: Pick<Room, "kind" | "chat_mode" | "avatar_url" | "avatar_emoji" | "avatar_color" | "members">;
  size?: "md" | "lg";
}

export const RoomAvatar: React.FC<RoomAvatarProps> = ({ room, size = "md" }) => {
  const { t } = useTranslation("chat");
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const sizeCls = size === "lg" ? "lg" : "";

  if (room.kind === "self") {
    return <UserAvatar size={size} />;
  }
  if (room.avatar_url) {
    const src = resolveMediaSrc(room.avatar_url, uploadsDir);
    return (
      <div className={`avatar ${sizeCls}`} style={{ backgroundColor: "#ebedf0" }}>
        <img className="avatar-img" src={src} alt="" />
      </div>
    );
  }
  if (room.avatar_emoji) {
    return (
      <div
        className={`avatar ${sizeCls}`}
        style={{ backgroundColor: room.avatar_color || "#1456f0" }}
      >
        {room.avatar_emoji}
      </div>
    );
  }
  if (room.chat_mode === "chief") {
    return (
      <div
        className={`avatar ${sizeCls} is-chief-avatar`}
        style={{ backgroundColor: "#17191c", color: "#ffffff" }}
      >
        {t("chief.shortMark")}
      </div>
    );
  }
  if (room.kind === "dm" && room.members.length > 0) {
    const m = room.members[0];
    return <AgentAvatar emoji={m.avatar_emoji} color={m.avatar_color} size={size === "lg" ? "lg" : "md"} />;
  }
  const tiles: Pick<Agent, "avatar_emoji" | "avatar_color">[] = room.members.slice(0, 4);
  if (tiles.length === 0) {
    return <AgentAvatar emoji="💬" color="#1456f0" size={size === "lg" ? "lg" : "md"} />;
  }
  return (
    <div className={`avatar-group ${sizeCls}`}>
      {tiles.map((m, idx) => (
        <div
          key={idx}
          className="avatar-group-cell"
          style={{
            backgroundColor: isAvatarImageUrl(m.avatar_emoji)
              ? "#ebedf0"
              : m.avatar_color || "#1456f0",
          }}
        >
          {isAvatarImageUrl(m.avatar_emoji) ? (
            <img
              className="avatar-img"
              src={resolveMediaSrc(m.avatar_emoji, uploadsDir)}
              alt=""
            />
          ) : (
            m.avatar_emoji || "🤖"
          )}
        </div>
      ))}
    </div>
  );
};
