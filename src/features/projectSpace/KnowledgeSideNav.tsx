import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { ProjectDoc, Workspace } from "@/shared/types/domain";
import {
  ArrowUpRightIcon,
  BookOpenIcon,
  FolderIcon,
  PlusIcon,
  SearchIcon,
  SparkIcon,
} from "@/shared/ui/Icons";
import { formatDocContributors, resolveSelfNickname } from "@/shared/utils/formatters";
import { countReadableDocs } from "@/shared/utils/projectDocTree";
import { buildWorkspaceChildrenMap } from "@/shared/utils/workspaceTree";

export interface KnowledgeSideNavProps {
  /** Called after activating an item (used by `DesktopRailFlyout` to dismiss the hover menu). */
  onItemActivated?: () => void;
  /** Optional controlled search query when synced with a parent hub view. */
  searchQuery?: string;
  onChangeSearchQuery?: (q: string) => void;
  searchInputRef?: React.RefObject<HTMLInputElement | null>;
  /** Optional custom handler when clicking `+` to create a doc in a project. */
  onCreateDocInWorkspace?: (rootWorkspaceId: string, parentId?: number | null) => void;
}

/**
 * Unified Secondary Menu for Knowledge Base (Projects + Personal & Agent Experience):
 * Keeps the rail hover flyout cleanly scoped to top-level projects and personal/experience assets,
 * while the full hierarchical folder/document tree lives directly inside the active project stage.
 */
export const KnowledgeSideNav: React.FC<KnowledgeSideNavProps> = ({
  onItemActivated,
  searchQuery,
  onChangeSearchQuery,
  searchInputRef,
  onCreateDocInWorkspace,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const tab = useAppStore((s) => s.tab);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const projectDocProposals = useAppStore((s) => s.projectDocProposals);
  const memories = useAppStore((s) => s.memories);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const knowledgeSubView = useAppStore((s) => s.knowledgeSubView);
  const activeProjectSpaceRootId = useAppStore((s) => s.activeProjectSpaceRootId);

  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const setKnowledgeSubView = useAppStore((s) => s.setKnowledgeSubView);
  const upsertProjectDoc = useAppStore((s) => s.upsertProjectDoc);
  const toast = useAppStore((s) => s.toast);

  const [localQuery, setLocalQuery] = useState("");
  const creatingRef = useRef(false);

  const query = searchQuery !== undefined ? searchQuery : localQuery;
  const setQuery = onChangeSearchQuery || setLocalQuery;
  const q = query.trim().toLowerCase();

  const allRootWorkspaces = useMemo(() => {
    const childrenMap = buildWorkspaceChildrenMap(workspaces);
    return childrenMap.get("") || [];
  }, [workspaces]);

  const { projectWorkspaces, personalWorkspace } = useMemo(() => {
    const named = allRootWorkspaces.filter((w) => !w.is_default);
    const def = allRootWorkspaces.find((w) => w.is_default) || null;
    if (named.length > 0 && def) {
      return { projectWorkspaces: named, personalWorkspace: def };
    }
    return { projectWorkspaces: allRootWorkspaces, personalWorkspace: null };
  }, [allRootWorkspaces]);

  const docsByRoot = useMemo(() => {
    const map = new Map<string, ProjectDoc[]>();
    for (const d of projectDocs) {
      const list = map.get(d.root_workspace_id);
      if (list) list.push(d);
      else map.set(d.root_workspace_id, [d]);
    }
    return map;
  }, [projectDocs]);

  const pendingProposalsByRoot = useMemo(() => {
    const map = new Map<string, number>();
    for (const p of projectDocProposals) {
      if (p.status !== "pending") continue;
      map.set(p.root_workspace_id, (map.get(p.root_workspace_id) || 0) + 1);
    }
    return map;
  }, [projectDocProposals]);

  const visibleProjects = useMemo(() => {
    if (!q) return projectWorkspaces;
    return projectWorkspaces.filter((ws) => {
      if (ws.name.toLowerCase().includes(q)) return true;
      const docs = docsByRoot.get(ws.id) || [];
      return docs.some((d) => d.title.toLowerCase().includes(q));
    });
  }, [projectWorkspaces, docsByRoot, q]);

  const personalDocCount = useMemo(() => {
    if (!personalWorkspace) return 0;
    return countReadableDocs(docsByRoot.get(personalWorkspace.id) || []);
  }, [personalWorkspace, docsByRoot]);

  const pendingExperiencesCount = useMemo(
    () => memories.filter((m) => m.status === "pending").length,
    [memories]
  );
  const approvedExperiencesCount = useMemo(
    () => memories.filter((m) => m.status === "approved").length,
    [memories]
  );

  const isInKb = tab === "projectSpace";
  const effectiveActiveRootId =
    activeProjectSpaceRootId || projectWorkspaces[0]?.id || personalWorkspace?.id || "";

  const isPersonalActive =
    isInKb &&
    knowledgeSubView === "docs" &&
    Boolean(personalWorkspace && effectiveActiveRootId === personalWorkspace.id);

  const handleOpenWorkspaceFolder = useCallback(
    (ws: Workspace) => {
      const cwd = ws.cwd.trim();
      if (!cwd) return;
      void ipc.openLink(cwd, cwd, "reveal").catch((e) => {
        toast((e as Error).message || String(e));
      });
    },
    [toast]
  );

  const handleCreateDoc = useCallback(
    async (wsId: string) => {
      if (onCreateDocInWorkspace) {
        onCreateDocInWorkspace(wsId, null);
        onItemActivated?.();
        return;
      }
      if (creatingRef.current || !wsId) return;
      creatingRef.current = true;
      try {
        const selfName = resolveSelfNickname(rooms, activeRoomId, t("common:labels.meShort"));
        const authors = formatDocContributors(undefined, selfName, t("common:labels.meShort"));
        const created = await ipc.createProjectDocDraft({
          workspace_id: wsId,
          parent_id: null,
          node_type: "doc",
          title: t("projectSpace:inline.untitledDoc"),
          category: "design",
          summary: "",
          content: "",
          source_room_id: "",
          source_room_name: "",
          source_msg_id: null,
          author_name: authors,
        });
        upsertProjectDoc(created);
        openProjectSpace(wsId, created.id);
        onItemActivated?.();
      } catch (e) {
        toast((e as Error).message);
      } finally {
        creatingRef.current = false;
      }
    },
    [
      onCreateDocInWorkspace,
      onItemActivated,
      rooms,
      activeRoomId,
      t,
      upsertProjectDoc,
      openProjectSpace,
      toast,
    ]
  );

  const handleSelectProject = (ws: Workspace) => {
    openProjectSpace(ws.id, null);
    onItemActivated?.();
  };

  return (
    <div className="kb-sidenav">
      {/* Search Box */}
      <div className="kb-sb-search-wrap">
        <SearchIcon size={13} className="kb-sb-search-ico" />
        <input
          ref={searchInputRef}
          type="text"
          className="kb-sb-search-input"
          value={query}
          placeholder={t("projectSpace:hub.searchPlaceholder")}
          onChange={(e) => setQuery(e.target.value)}
        />
        {query && (
          <button
            type="button"
            className="kb-sb-search-clear"
            aria-label={t("common:actions.clear")}
            onClick={() => setQuery("")}
          >
            ×
          </button>
        )}
      </div>

      {/* Scrollable Projects List + Personal & Agent Experience */}
      <div className="kb-sb-scroll">
        <div className="kb-sb-section-title">{t("common:shell.knowledgeSpaces")}</div>
        <div className="kb-sb-proj-list">
          {visibleProjects.length === 0 ? (
            <div className="kb-sb-empty-hint">{t("common:shell.knowledgeEmpty")}</div>
          ) : (
            visibleProjects.map((ws) => {
              const wsDocs = docsByRoot.get(ws.id) || [];
              const docCount = countReadableDocs(wsDocs);
              const pendingProposalsCount = pendingProposalsByRoot.get(ws.id) || 0;
              const isSelected =
                isInKb &&
                knowledgeSubView === "docs" &&
                effectiveActiveRootId === ws.id;

              return (
                <div
                  key={ws.id}
                  className={`kb-sb-proj-row ${isSelected ? "is-active" : ""}`}
                >
                  <button
                    type="button"
                    className="kb-sb-proj-main"
                    onClick={() => handleSelectProject(ws)}
                    title={ws.name}
                  >
                    <FolderIcon size={14} className="kb-sb-proj-ico" />
                    <span className="kb-sb-proj-name">{ws.name}</span>
                  </button>

                  <div className="kb-sb-proj-right">
                    <span
                      className={`kb-sb-proj-count ${
                        pendingProposalsCount > 0 ? "is-amber" : ""
                      }`}
                    >
                      {pendingProposalsCount > 0
                        ? t("projectSpace:hub.revisionBtnCount", {
                            count: pendingProposalsCount,
                          })
                        : docCount}
                    </span>
                    <div className="kb-sb-proj-hover-ops">
                      {ws.cwd.trim() && (
                        <button
                          type="button"
                          className="kb-sb-micro-btn"
                          title={t("projectSpace:hub.openLocalDirTip", { path: ws.cwd })}
                          aria-label={t("projectSpace:hub.openLocalDir")}
                          onClick={() => handleOpenWorkspaceFolder(ws)}
                        >
                          <ArrowUpRightIcon size={11.5} />
                        </button>
                      )}
                      <button
                        type="button"
                        className="kb-sb-micro-btn"
                        title={t("projectSpace:hub.newDocInProject", { name: ws.name })}
                        aria-label={t("projectSpace:newDoc")}
                        onClick={() => void handleCreateDoc(ws.id)}
                      >
                        <PlusIcon size={11.5} />
                      </button>
                    </div>
                  </div>
                </div>
              );
            })
          )}
        </div>

        {/* Personal & Experience Assets Section */}
        <div className="kb-sb-section-divider" />
        <div className="kb-sb-section-title">{t("projectSpace:hub.personalAndExpSection")}</div>

        <div className="kb-sb-assets">
          {personalWorkspace && (
            <button
              type="button"
              className={`kb-sb-asset-row ${isPersonalActive ? "is-active" : ""}`}
              onClick={() => {
                openProjectSpace(personalWorkspace.id, null);
                onItemActivated?.();
              }}
            >
              <span className="kb-sb-asset-left">
                <BookOpenIcon size={14} className="kb-sb-asset-ico" />
                <span className="kb-sb-asset-title">{t("projectSpace:hub.personalKnowledge")}</span>
              </span>
              <span className="kb-sb-asset-right">{personalDocCount}</span>
            </button>
          )}

          <button
            type="button"
            className={`kb-sb-asset-row ${
              isInKb && knowledgeSubView === "experiences" ? "is-active" : ""
            }`}
            onClick={() => {
              setKnowledgeSubView("experiences", null);
              onItemActivated?.();
            }}
          >
            <span className="kb-sb-asset-left">
              <SparkIcon size={14} className="kb-sb-asset-ico" />
              <span className="kb-sb-asset-title">
                {t("projectSpace:knowledgeHub.tabExperiences")}
              </span>
            </span>
            <span
              className={`kb-sb-asset-right ${pendingExperiencesCount > 0 ? "is-amber" : ""}`}
            >
              {pendingExperiencesCount > 0
                ? t("projectSpace:hub.pendingShort", { count: pendingExperiencesCount })
                : approvedExperiencesCount}
            </span>
          </button>
        </div>

        {/* Quiet Context Legend */}
        <div className="kb-sb-legend">
          <span className="kb-sb-dot is-green" aria-hidden="true" />
          <span>{t("projectSpace:hub.coreContextLegend")}</span>
        </div>
      </div>
    </div>
  );
};
