import type { MentionSource } from "@/shared/mentions/types";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

/** Built-in `@` source for group members and `@所有人`. */
export const memberMentionSource: MentionSource = {
  id: "members",
  labelKey: "chat:mentions.categories.members",
  ownedKinds: ["member", "all"],

  isAvailable: ({ room }) =>
    (room.kind === "group" || room.kind === "self") && room.members.length > 0,

  search: (query, { room, t }) => {
    if (room.kind !== "group" && room.kind !== "self") return [];
    const allLabel = t("chat:composer.mentionAll");
    const includeAll = room.kind === "group" || room.members.length > 1;
    const items = [
      ...(includeAll
        ? [
            {
              key: "members:__all__",
              sourceId: "members",
              kind: "all",
              label: `@${allLabel}`,
              subtitle: t("chat:composer.mentionAllDesc"),
              badge: {
                iconKind: "all" as const,
                emoji: "📢",
                color: "#1456f0",
              },
              insertText: `@${allLabel} `,
            },
          ]
        : []),
      ...room.members.map((m) => ({
        key: `members:${m.id}`,
        sourceId: "members",
        kind: "member",
        label: m.display_name,
        subtitle: [getAgentRoleLabel(m.title, t), m.personality, m.provider]
          .filter(Boolean)
          .join(" · "),
        badge: {
          iconKind: "member" as const,
          emoji: m.avatar_emoji,
          color: m.avatar_color,
        },
        insertText: `@${m.display_name} `,
      })),
    ];

    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (item) =>
        item.label.toLowerCase().includes(q) || item.subtitle.toLowerCase().includes(q)
    );
  },
};
