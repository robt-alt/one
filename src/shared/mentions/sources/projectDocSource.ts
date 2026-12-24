import type { MentionItem, MentionSource } from "@/shared/mentions/types";
import { buildDocPathMap, isDocFolder, isDocPublished } from "@/shared/utils/projectDocTree";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

/** Built-in `@` source for the current root project's Project Space documents & folders. */
export const projectDocMentionSource: MentionSource = {
  id: "projectDocs",
  labelKey: "chat:mentions.categories.docs",
  ownedKinds: ["doc", "doc_folder"],

  isAvailable: ({ room, workspaces, projectDocs }) => {
    if (room.kind === "self" || !room.workspace_id) return false;
    const root = resolveRootWorkspace(workspaces, room.workspace_id);
    if (!root) return false;
    return projectDocs.some((d) => d.root_workspace_id === root.id && isDocPublished(d));
  },

  search: (query, { room, workspaces, projectDocs, t }) => {
    if (room.kind === "self" || !room.workspace_id) return [];
    const root = resolveRootWorkspace(workspaces, room.workspace_id);
    if (!root) return [];
    const rootDocs = projectDocs.filter(
      (d) => d.root_workspace_id === root.id && isDocPublished(d)
    );
    if (!rootDocs.length) return [];

    const pathMap = buildDocPathMap(rootDocs);
    const q = query.trim().toLowerCase();

    const items: MentionItem[] = [];
    for (const d of rootDocs) {
      const folder = isDocFolder(d);
      const path = pathMap.get(d.id) || d.title;
      if (q) {
        const hay = `${d.title} ${path} ${d.summary} #${d.id}`.toLowerCase();
        if (!hay.includes(q)) continue;
      }

      const catTag = folder
        ? t("projectSpace:outline.folderBadge")
        : t(`projectSpace:categories.${d.category}` as never, { defaultValue: d.category });
      const subtitleParts = [
        path !== d.title ? path : "",
        !folder ? `#${d.id} · v${d.version}` : "",
        d.summary,
      ].filter(Boolean);

      items.push({
        key: `pdoc:${d.id}`,
        sourceId: "projectDocs",
        kind: folder ? "doc_folder" : "doc",
        label: d.title,
        subtitle: subtitleParts.join(" · "),
        badge: {
          iconKind: folder ? "folder" : "doc",
          tagText: catTag,
          docCategory: folder ? undefined : String(d.category),
        },
        insertText: "",
        reference: {
          kind: folder ? "doc_folder" : "doc",
          id: String(d.id),
          label: d.title,
          subtitle: path !== d.title ? path : catTag,
          meta: folder
            ? { node_type: "folder" }
            : { category: d.category, version: d.version },
        },
      });
    }

    // Prefer documents first when browsing without query, keeping folders right below.
    items.sort((a, b) => Number(a.kind === "doc_folder") - Number(b.kind === "doc_folder"));
    return items.slice(0, 20);
  },

  describeReference: (ref, t) => {
    const isFolder = ref.kind === "doc_folder";
    return {
      iconKind: isFolder ? "folder" : "doc",
      toneClass: isFolder ? "tone-folder" : "tone-doc",
      tagLabel: isFolder
        ? t("chat:mentions.refTags.doc_folder")
        : t("chat:mentions.refTags.doc"),
    };
  },

  onOpenReference: (ref, actions) => {
    const numericId = Number(ref.id);
    actions.openProjectSpaceDrawer(Number.isFinite(numericId) && numericId > 0 ? numericId : null);
  },
};
