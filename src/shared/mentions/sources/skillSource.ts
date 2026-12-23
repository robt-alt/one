import type { MentionSource } from "@/shared/mentions/types";

/** Built-in `@` source for explicitly activating a Vault Skill on the current turn. */
export const skillMentionSource: MentionSource = {
  id: "skills",
  labelKey: "chat:mentions.categories.skills",
  ownedKinds: ["skill"],

  isAvailable: ({ skills }) => skills.some((s) => s.enabled),

  search: (query, { skills, t }) => {
    const q = query.trim().toLowerCase();
    return skills
      .filter((s) => {
        if (!s.enabled) return false;
        if (!q) return true;
        return (
          s.name.toLowerCase().includes(q) ||
          s.description.toLowerCase().includes(q)
        );
      })
      .slice(0, 16)
      .map((s) => ({
        key: `skill:${s.id}`,
        sourceId: "skills",
        kind: "skill",
        label: s.name,
        subtitle: s.description || t("chat:mentions.skillDefaultSub"),
        badge: {
          iconKind: "skill" as const,
          tagText: t("chat:mentions.refTags.skill"),
        },
        insertText: "",
        reference: {
          kind: "skill",
          id: s.id,
          label: s.name,
          subtitle: s.description,
        },
      }));
  },

  describeReference: (_ref, t) => ({
    iconKind: "skill",
    toneClass: "tone-skill",
    tagLabel: t("chat:mentions.refTags.skill"),
  }),

  onOpenReference: (_ref, actions) => {
    actions.openVaultSkills();
  },
};
