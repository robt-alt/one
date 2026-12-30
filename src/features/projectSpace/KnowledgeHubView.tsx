import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useDocPresenceMap } from "@/features/projectSpace/docPresence";
import { KnowledgeDocStage } from "@/features/projectSpace/KnowledgeDocStage";
import { KnowledgeExperienceView } from "@/features/projectSpace/KnowledgeExperienceView";
import { KnowledgeProjectOverview } from "@/features/projectSpace/KnowledgeProjectOverview";
import {
  KnowledgeRevisionDrawer,
  type KnowledgeDrawerTab,
  type PendingReviewTarget,
} from "@/features/projectSpace/KnowledgeRevisionDrawer";
import { KnowledgeSideNav } from "@/features/projectSpace/KnowledgeSideNav";
import { ProjectDocInlineEditor } from "@/features/projectSpace/ProjectDocInlineEditor";
import { ProjectDocTree } from "@/features/projectSpace/ProjectDocTree";
import { ProjectFolderStage } from "@/features/projectSpace/ProjectFolderStage";
import { ipc } from "@/shared/api/ipcClient";
import { getDesktopRailWidth } from "@/shared/config/layout";
import { useResizablePane } from "@/shared/hooks/useResizablePane";
import type {
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocNodeType,
  ProjectDocProposal,
} from "@/shared/types/domain";
import {
  BookOpenIcon,
  FileTextIcon,
  FolderPlusIcon,
  SearchIcon,
  SidebarToggleIcon,
  SquarePenIcon,
} from "@/shared/ui/Icons";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { formatDocContributors, resolveSelfNickname } from "@/shared/utils/formatters";
import {
  buildDocChildrenMap,
  getDocAncestors,
  getDocDisplayTitle,
  isDocDraftOnly,
  isDocFolder,
  planDocMovePatches,
} from "@/shared/utils/projectDocTree";
import { buildWorkspaceChildrenMap } from "@/shared/utils/workspaceTree";

function deriveShortTitle(text: string, fallback: string): string {
  const firstLine = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find(Boolean);
  if (!firstLine) return fallback;
  return firstLine.length > 36 ? `${firstLine.slice(0, 36)}…` : firstLine;
}

/**
 * 06 · Unified Knowledge Base Workbench Shell (Penpot 06-A / 06-B / 06-C):
 * - Enforces Global Max-2-Column Law: 248px collapsible sidebar + fluid main stage, OR
 *   collapsed sidebar + main stage + 480px Revision & Lineage right drawer.
 * - Unifies Project Docs, Personal Knowledge, Local Working Directory files,
 *   Text-Selection 3-Action Dispatch, and Agent Experience Library under one calm shell.
 */
export const KnowledgeHubView: React.FC = () => {
  const { t } = useTranslation(["projectSpace", "common", "chat"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const projectDocProposals = useAppStore((s) => s.projectDocProposals);
  const workOrders = useAppStore((s) => s.workOrders);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const knowledgeSubView = useAppStore((s) => s.knowledgeSubView);
  const activeProjectSpaceRootId = useAppStore((s) => s.activeProjectSpaceRootId);
  const selectedDocId = useAppStore((s) => s.projectSpaceSelectedDocId);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);

  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const selectProjectSpaceDoc = useAppStore((s) => s.selectProjectSpaceDoc);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const upsertProjectDoc = useAppStore((s) => s.upsertProjectDoc);
  const setProjectDocProposals = useAppStore((s) => s.setProjectDocProposals);
  const dismissDocCitation = useAppStore((s) => s.dismissDocCitation);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);
  const openModal = useAppStore((s) => s.openModal);
  const openCloudLogin = useAppStore((s) => s.openCloudLogin);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const [treeQuery, setTreeQuery] = useState("");
  const [directoryOpen, setDirectoryOpen] = useState(true);
  const [drawerTab, setDrawerTab] = useState<KnowledgeDrawerTab | null>(null);
  const [reviewTarget, setReviewTarget] = useState<PendingReviewTarget | null>(null);
  const [drawerWidth, setDrawerWidth] = useState<number>(() => {
    try {
      const saved = Number(localStorage.getItem("one_kb_drawer_width"));
      if (Number.isFinite(saved) && saved >= 340 && saved <= 760) return saved;
    } catch {
      // ignore storage errors
    }
    return 480;
  });
  const [draggingSplit, setDraggingSplit] = useState(false);
  const [editingDocId, setEditingDocId] = useState<number | null>(null);
  const [justCreatedDocId, setJustCreatedDocId] = useState<number | null>(null);
  const [showToc, setShowToc] = useState(false);
  const creatingDocRef = useRef(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const shellRef = useRef<HTMLDivElement>(null);
  const draggingRef = useRef(false);

  const treePane = useResizablePane({
    storageKey: "one_kb_doc_tree_width",
    direction: "x",
    defaultSize: 236,
    minSize: 188,
    getMaxSize: () => Math.min(360, window.innerWidth - getDesktopRailWidth() - 520),
  });

  const isFlyoutPinned = pinnedFlyoutTabs.includes("projectSpace");
  // Global Max-2-Column Law: when right 480px drawer is open, temporarily hide any pinned left sidebar.
  const showPinnedSidebar = isFlyoutPinned && drawerTab === null;
  const showRestorePinnedBtn = isFlyoutPinned && drawerTab !== null;

  const allRootWorkspaces = useMemo(() => {
    const childrenMap = buildWorkspaceChildrenMap(workspaces);
    return childrenMap.get("") || [];
  }, [workspaces]);

  // Separate named project spaces from the default personal space when both exist.
  const { projectWorkspaces, personalWorkspace } = useMemo(() => {
    const named = allRootWorkspaces.filter((w) => !w.is_default);
    const def = allRootWorkspaces.find((w) => w.is_default) || null;
    if (named.length > 0 && def) {
      return { projectWorkspaces: named, personalWorkspace: def };
    }
    return { projectWorkspaces: allRootWorkspaces, personalWorkspace: null };
  }, [allRootWorkspaces]);

  const workspaceById = useMemo(
    () => new Map(workspaces.map((w) => [w.id, w])),
    [workspaces]
  );

  // Resolve explicitly selected doc; when null, render the Yuque-style Project Overview catalog.
  const activeDoc = useMemo<ProjectDoc | null>(() => {
    if (knowledgeSubView === "experiences") return null;
    if (selectedDocId !== null) {
      const exact = projectDocs.find((d) => d.id === selectedDocId);
      if (exact) return exact;
    }
    return null;
  }, [knowledgeSubView, selectedDocId, projectDocs]);

  const effectiveRootId =
    activeDoc?.root_workspace_id ||
    activeProjectSpaceRootId ||
    projectWorkspaces[0]?.id ||
    personalWorkspace?.id ||
    "";

  const rootWorkspace = effectiveRootId ? workspaceById.get(effectiveRootId) || null : null;

  const rootDocs = useMemo(
    () => projectDocs.filter((d) => d.root_workspace_id === effectiveRootId),
    [projectDocs, effectiveRootId]
  );

  const childrenMap = useMemo(() => buildDocChildrenMap(rootDocs), [rootDocs]);
  const presenceMap = useDocPresenceMap(effectiveRootId, rootDocs);

  const activeAncestors = useMemo(
    () => (activeDoc ? getDocAncestors(rootDocs, activeDoc.id) : []),
    [rootDocs, activeDoc]
  );
  const activeChildren = useMemo(
    () => (activeDoc ? childrenMap.get(activeDoc.id) || [] : []),
    [childrenMap, activeDoc]
  );
  const activePresence = activeDoc ? presenceMap.get(activeDoc.id) || null : null;

  const isEditingActive = Boolean(
    activeDoc && (editingDocId === activeDoc.id || isDocDraftOnly(activeDoc))
  );

  const linkedOrders = useMemo(() => {
    if (!activeDoc) return [];
    return workOrders
      .filter((o) => Array.isArray(o.source_doc_ids) && o.source_doc_ids.includes(activeDoc.id))
      .sort((a, b) => b.updated_at - a.updated_at);
  }, [workOrders, activeDoc]);

  const pendingProposalCountByDoc = useMemo(() => {
    const map = new Map<number, number>();
    for (const p of projectDocProposals) {
      if (p.status !== "pending") continue;
      map.set(p.doc_id, (map.get(p.doc_id) || 0) + 1);
    }
    return map;
  }, [projectDocProposals]);

  const activeDocProposals = useMemo<ProjectDocProposal[]>(() => {
    if (!activeDoc) return [];
    return projectDocProposals
      .filter((p) => p.doc_id === activeDoc.id && p.status === "pending")
      .sort((a, b) => b.created_at - a.created_at);
  }, [projectDocProposals, activeDoc]);

  const activeReviewProposal = useMemo<ProjectDocProposal | null>(() => {
    if (reviewTarget?.kind === "draft") return null;
    if (reviewTarget?.kind === "proposal") {
      const exact = activeDocProposals.find((p) => p.id === reviewTarget.proposalId);
      if (exact) return exact;
    }
    return activeDocProposals[0] || null;
  }, [reviewTarget, activeDocProposals]);

  const totalLinksCount = useMemo(() => {
    if (!activeDoc) return 0;
    const hasSourceRoom =
      Boolean(activeDoc.source_room_id) &&
      rooms.some((r) => r.id === activeDoc.source_room_id);
    const bodyLower = `${activeDoc.title}\n${activeDoc.summary}\n${activeDoc.content}`.toLowerCase();
    const relatedCount = rootDocs.filter((d) => {
      if (d.id === activeDoc.id || isDocFolder(d)) return false;
      const titleLower = d.title.trim().toLowerCase();
      return (
        (titleLower.length >= 2 && bodyLower.includes(titleLower)) ||
        bodyLower.includes(`#${d.id}`) ||
        d.parent_id === activeDoc.id ||
        (activeDoc.parent_id !== null && d.id === activeDoc.parent_id)
      );
    }).length;
    return linkedOrders.length + (hasSourceRoom ? 1 : 0) + relatedCount;
  }, [activeDoc, linkedOrders.length, rooms, rootDocs]);

  // Clear edit state & close drawer when switching documents or sub-views.
  useEffect(() => {
    if (editingDocId !== null && activeDoc?.id !== editingDocId) {
      setEditingDocId(null);
      setJustCreatedDocId(null);
    }
  }, [activeDoc?.id, editingDocId]);

  useEffect(() => {
    setReviewTarget(null);
  }, [activeDoc?.id]);

  useEffect(() => {
    if (knowledgeSubView === "experiences") {
      setDrawerTab(null);
    }
  }, [knowledgeSubView]);

  const handleToggleDrawerTab = useCallback((tab: KnowledgeDrawerTab) => {
    setDrawerTab((prev) => (prev === tab ? null : tab));
  }, []);

  const handleRestorePinnedSidebar = useCallback(() => {
    setDrawerTab(null);
  }, []);

  const handleStartDragSplit = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const container = shellRef.current;
    if (!container) return;
    draggingRef.current = true;
    setDraggingSplit(true);
    const prevCursor = document.body.style.cursor;
    const prevSelect = document.body.style.userSelect;
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";

    let latestWidth = drawerWidth;
    const onMove = (ev: PointerEvent) => {
      if (!draggingRef.current) return;
      const rect = container.getBoundingClientRect();
      const rawRight = rect.right - ev.clientX;
      const minW = 340;
      const maxW = Math.max(480, Math.round(rect.width * 0.62));
      const clamped = Math.min(maxW, Math.max(minW, Math.round(rawRight)));
      latestWidth = clamped;
      setDrawerWidth(clamped);
    };

    const onUp = () => {
      draggingRef.current = false;
      setDraggingSplit(false);
      document.body.style.cursor = prevCursor;
      document.body.style.userSelect = prevSelect;
      try {
        localStorage.setItem("one_kb_drawer_width", String(latestWidth));
      } catch {
        // ignore storage errors
      }
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  }, [drawerWidth]);

  const handleCreateDocImmediate = useCallback(
    async (targetWsId: string, parentId: number | null) => {
      if (creatingDocRef.current || !targetWsId) return;
      creatingDocRef.current = true;
      try {
        if (query) setQuery("");
        const selfName = resolveSelfNickname(rooms, activeRoomId, t("common:labels.meShort"));
        const authors = formatDocContributors(undefined, selfName, t("common:labels.meShort"));
        const created = await ipc.createProjectDocDraft({
          workspace_id: targetWsId,
          parent_id: parentId,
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
        setDrawerTab(null);
        setJustCreatedDocId(created.id);
        openProjectSpace(targetWsId, created.id);
        setEditingDocId(created.id);
      } catch (e) {
        toast((e as Error).message);
      } finally {
        creatingDocRef.current = false;
      }
    },
    [query, rooms, activeRoomId, t, upsertProjectDoc, openProjectSpace, toast]
  );

  const openCreateNode = useCallback(
    (targetWsId: string, parentId: number | null, nodeType: ProjectDocNodeType) => {
      if (nodeType === "doc") {
        void handleCreateDocImmediate(targetWsId, parentId);
        return;
      }
      openModal({
        type: "projectDoc",
        existing: null,
        workspaceId: targetWsId,
        initialParentId: parentId,
        initialNodeType: nodeType,
      });
    },
    [handleCreateDocImmediate, openModal]
  );

  // Keyboard shortcut: press `N` outside inputs to quickly create a new doc (matches Penpot footer hint).
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.key === "n" || e.key === "N") {
        if (knowledgeSubView === "docs" && effectiveRootId && !isEditingActive) {
          e.preventDefault();
          void handleCreateDocImmediate(effectiveRootId, null);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [knowledgeSubView, effectiveRootId, isEditingActive, handleCreateDocImmediate]);

  const handleToggleDirectory = useCallback(() => {
    if (drawerTab !== null) {
      setDrawerTab(null);
      setDirectoryOpen(true);
      return;
    }
    setDirectoryOpen((v) => !v);
  }, [drawerTab]);

  const handleMoveNode = useCallback(
    async (doc: ProjectDoc, targetParentId: number | null, insertIndex?: number) => {
      try {
        const patches = planDocMovePatches(rootDocs, doc, targetParentId, insertIndex);
        if (patches.length === 0) return;
        for (const patch of patches) {
          const body: { parent_id?: number | null; sort_order: number } = {
            sort_order: patch.sort_order,
          };
          if ("parent_id" in patch) {
            body.parent_id = patch.parent_id;
          }
          await ipc.updateProjectDoc(patch.id, body);
        }
        toast(t("projectSpace:toast.moved", { title: doc.title }));
      } catch (e) {
        toast((e as Error).message);
      }
    },
    [rootDocs, toast, t]
  );

  const handleCopyMarkdown = useCallback(
    async (doc: ProjectDoc) => {
      if (await copyTextToClipboard(doc.content)) {
        toast(t("projectSpace:copied"));
      }
    },
    [toast, t]
  );

  const handleDeleteDoc = useCallback(
    (doc: ProjectDoc) => {
      const directChildren = childrenMap.get(doc.id) || [];
      const folder = isDocFolder(doc);
      openModal({
        type: "confirm",
        title: folder ? t("projectSpace:deleteFolderTitle") : t("projectSpace:deleteTitle"),
        message:
          directChildren.length > 0
            ? t("projectSpace:deleteConfirmWithChildren", {
                title: doc.title,
                count: directChildren.length,
              })
            : t("projectSpace:deleteConfirm", { title: doc.title }),
        danger: true,
        confirmLabel: t("common:actions.delete"),
        onConfirm: async () => {
          await ipc.deleteProjectDoc(doc.id);
          setDrawerTab(null);
          if (selectedDocId === doc.id) {
            selectProjectSpaceDoc(doc.parent_id ?? null);
          }
          toast(t("projectSpace:toast.deleted", { title: doc.title }));
        },
      });
    },
    [childrenMap, openModal, t, selectedDocId, selectProjectSpaceDoc, toast]
  );

  const handlePublishDraftFromDrawer = useCallback(async () => {
    if (!activeDoc) return;
    try {
      const published = await ipc.publishProjectDoc(activeDoc.id, {
        title: activeDoc.draft_title || activeDoc.title,
        category: activeDoc.draft_category || activeDoc.category,
        parent_id: activeDoc.draft_parent_set ? activeDoc.draft_parent_id : activeDoc.parent_id,
        summary: activeDoc.draft_summary || activeDoc.summary,
        content: activeDoc.draft_content || activeDoc.content,
      });
      upsertProjectDoc(published);
      toast(
        t("projectSpace:toast.published", {
          title: published.title,
          version: published.version,
        })
      );
    } catch (e) {
      toast((e as Error).message);
    }
  }, [activeDoc, upsertProjectDoc, toast, t]);

  const handleDiscardDraftFromDrawer = useCallback(async () => {
    if (!activeDoc) return;
    try {
      const updated = await ipc.discardProjectDocDraft(activeDoc.id);
      if (updated) {
        upsertProjectDoc(updated);
      }
      toast(t("projectSpace:toast.draftDiscarded"));
    } catch (e) {
      toast((e as Error).message);
    }
  }, [activeDoc, upsertProjectDoc, toast, t]);

  const handleAcceptProposalFromDrawer = useCallback(
    async (proposal: ProjectDocProposal) => {
      try {
        const res = await ipc.acceptProjectDocProposal(proposal.id);
        upsertProjectDoc(res.doc);
        setProjectDocProposals(
          projectDocProposals.filter((p) => p.id !== proposal.id && p.status === "pending")
        );
        setReviewTarget(null);
        toast(
          t("projectSpace:toast.proposalAccepted", {
            title: res.doc.title,
            version: res.doc.version,
          })
        );
      } catch (e) {
        toast((e as Error).message);
      }
    },
    [upsertProjectDoc, setProjectDocProposals, projectDocProposals, toast, t]
  );

  const handleRejectProposalFromDrawer = useCallback(
    async (proposal: ProjectDocProposal) => {
      try {
        await ipc.rejectProjectDocProposal(proposal.id);
        setProjectDocProposals(
          projectDocProposals.filter((p) => p.id !== proposal.id && p.status === "pending")
        );
        setReviewTarget(null);
        toast(t("projectSpace:toast.proposalRejected"));
      } catch (e) {
        toast((e as Error).message);
      }
    },
    [setProjectDocProposals, projectDocProposals, toast, t]
  );

  const handleChangeCategory = useCallback(
    async (category: ProjectDocCategory) => {
      if (!activeDoc) return;
      try {
        const updated = await ipc.updateProjectDoc(activeDoc.id, { category });
        upsertProjectDoc(updated);
      } catch (e) {
        toast((e as Error).message);
      }
    },
    [activeDoc, upsertProjectDoc, toast]
  );

  const handleChangeContextWeight = useCallback(
    async (weight: "core" | "on_demand" | "excluded") => {
      if (!activeDoc) return;
      try {
        const updated = await ipc.updateProjectDoc(activeDoc.id, {
          context_weight: weight,
          bump_version: false,
        });
        upsertProjectDoc(updated);
      } catch (e) {
        toast((e as Error).message);
      }
    },
    [activeDoc, upsertProjectDoc, toast]
  );

  // Selection Bar Action 1: 询问主管
  const handleAskChiefSelection = useCallback(
    (selectedText: string) => {
      if (!activeDoc) return;
      const prompt = t("projectSpace:hub.askChiefQuoteTemplate", {
        docTitle: activeDoc.title,
        quote: selectedText,
      });
      startNewChiefChat(effectiveRootId || null, {
        prompt,
        docIds: [activeDoc.id],
      });
    },
    [activeDoc, effectiveRootId, startNewChiefChat, t]
  );

  // Selection Bar Action 2: 创建任务
  const handleCreateTaskSelection = useCallback(
    (selectedText: string) => {
      if (!activeDoc) return;
      openModal({
        type: "createWorkOrder",
        prefill: {
          rootWorkspaceId: effectiveRootId || undefined,
          sourceDocIds: [activeDoc.id],
          docCitation: {
            docId: activeDoc.id,
            docVersion: activeDoc.version,
            quote: selectedText,
          },
          title: deriveShortTitle(selectedText, activeDoc.title),
          brief: t("projectSpace:hub.createTaskQuoteTemplate", {
            docTitle: activeDoc.title,
            quote: selectedText,
          }),
        },
      });
    },
    [activeDoc, effectiveRootId, openModal, t]
  );

  // Selection Bar Action 3: 找人确认 (requires signed-in team mode; opens Create Task into human owner picker)
  const handleAskConfirmSelection = useCallback(
    (selectedText: string) => {
      if (!activeDoc) return;
      if (useAppStore.getState().cloudAuth.mode !== "signed_in") {
        openCloudLogin({
          reason: t("common:cloudAuth.gateAskConfirmReason"),
        });
        return;
      }
      openModal({
        type: "createWorkOrder",
        prefill: {
          rootWorkspaceId: effectiveRootId || undefined,
          sourceDocIds: [activeDoc.id],
          docCitation: {
            docId: activeDoc.id,
            docVersion: activeDoc.version,
            quote: selectedText,
          },
          title: t("projectSpace:hub.askConfirmTitleTemplate", {
            topic: deriveShortTitle(selectedText, activeDoc.title),
          }),
          brief: t("projectSpace:hub.askConfirmQuoteTemplate", {
            docTitle: activeDoc.title,
            quote: selectedText,
          }),
          initialPickerMode: "owner",
        },
      });
    },
    [activeDoc, effectiveRootId, openCloudLogin, openModal, t]
  );

  const handleDiscussDocInChat = useCallback(() => {
    if (!activeDoc) return;
    const prompt = activeReviewProposal
      ? t("projectSpace:hub.discussProposalTemplate", {
          author:
            activeReviewProposal.author_name || t("projectSpace:hub.proposalDefaultAuthor"),
          docTitle: activeDoc.title,
          reason: activeReviewProposal.reason || activeDoc.title,
        })
      : t("projectSpace:hub.discussDocTemplate", { docTitle: activeDoc.title });
    startNewChiefChat(effectiveRootId || null, {
      prompt,
      docIds: [activeDoc.id],
    });
  }, [activeDoc, activeReviewProposal, effectiveRootId, startNewChiefChat, t]);

  const handleCreateTaskFromDoc = useCallback(() => {
    if (!activeDoc) return;
    openModal({
      type: "createWorkOrder",
      prefill: {
        rootWorkspaceId: effectiveRootId || undefined,
        sourceDocIds: [activeDoc.id],
        title: activeDoc.title,
        brief: activeDoc.summary || "",
      },
    });
  }, [activeDoc, effectiveRootId, openModal]);

  const renderInlineBreadcrumb = () =>
    activeDoc ? (
      <nav className="pspace-breadcrumb in-topbar" aria-label="Breadcrumb">
        {showRestorePinnedBtn ? (
          <button
            type="button"
            className="kb-expand-sb-btn is-inline"
            title={t("common:shell.expandSidebar")}
            aria-label={t("common:shell.expandSidebar")}
            onClick={handleRestorePinnedSidebar}
          >
            <SidebarToggleIcon size={13.5} />
          </button>
        ) : !showPinnedSidebar ? (
          <button
            type="button"
            className={`kb-expand-sb-btn is-inline ${showDirectoryPane ? "is-active" : ""}`}
            title={t("projectSpace:outline.title")}
            aria-label={t("projectSpace:outline.title")}
            onClick={handleToggleDirectory}
          >
            <SidebarToggleIcon size={13.5} />
          </button>
        ) : null}
        <button
          type="button"
          className="pspace-crumb-btn"
          onClick={() => {
            setEditingDocId(null);
            setJustCreatedDocId(null);
            openProjectSpace(effectiveRootId, null);
          }}
        >
          {rootWorkspace?.name || t("common:labels.defaultWorkspace")}
        </button>
        {activeAncestors.map((anc) => (
          <span key={anc.id} className="pspace-crumb-seg">
            <span className="pspace-crumb-sep">/</span>
            <button
              type="button"
              className="pspace-crumb-btn"
              onClick={() => {
                setEditingDocId(null);
                setJustCreatedDocId(null);
                selectProjectSpaceDoc(anc.id);
              }}
            >
              {anc.title}
            </button>
          </span>
        ))}
        <span className="pspace-crumb-seg">
          <span className="pspace-crumb-sep">/</span>
          <span className="pspace-crumb-cur">{getDocDisplayTitle(activeDoc)}</span>
        </span>
      </nav>
    ) : null;

  const showRevisionDrawer =
    knowledgeSubView === "docs" &&
    drawerTab !== null &&
    activeDoc !== null &&
    !isEditingActive &&
    !isDocFolder(activeDoc);

  // Show hierarchical project directory pane on the left of the doc canvas unless right drawer is open.
  const showDirectoryPane =
    knowledgeSubView === "docs" &&
    directoryOpen &&
    !showRevisionDrawer &&
    !showPinnedSidebar &&
    rootDocs.length > 0;

  const renderDirectoryPane = () =>
    showDirectoryPane ? (
      <aside className="kb-doc-tree-pane" style={{ width: treePane.size }}>
        <div className="kb-doc-tree-head">
          <span className="kb-doc-tree-title" title={rootWorkspace?.name}>
            {t("projectSpace:outline.title")}
          </span>
          <div className="kb-doc-tree-actions">
            {effectiveRootId && (
              <>
                <button
                  type="button"
                  className="kb-sb-micro-btn"
                  title={t("projectSpace:newFolder")}
                  aria-label={t("projectSpace:newFolder")}
                  onClick={() => openCreateNode(effectiveRootId, null, "folder")}
                >
                  <FolderPlusIcon size={13} />
                </button>
                <button
                  type="button"
                  className="kb-sb-micro-btn"
                  title={t("projectSpace:newDoc")}
                  aria-label={t("projectSpace:newDoc")}
                  onClick={() => void handleCreateDocImmediate(effectiveRootId, null)}
                >
                  <FileTextIcon size={13} />
                </button>
              </>
            )}
          </div>
        </div>

        <div className="kb-doc-tree-search">
          <SearchIcon size={12.5} className="kb-doc-tree-search-ico" />
          <input
            type="text"
            value={treeQuery}
            placeholder={t("projectSpace:searchPlaceholder")}
            onChange={(e) => setTreeQuery(e.target.value)}
          />
          {treeQuery && (
            <button
              type="button"
              className="kb-sb-search-clear"
              aria-label={t("common:actions.clear")}
              onClick={() => setTreeQuery("")}
            >
              ×
            </button>
          )}
        </div>

        <div className="kb-doc-tree-scroll">
          <button
            type="button"
            className={`kb-tree-home-btn ${activeDoc === null ? "is-active" : ""}`}
            onClick={() => {
              setEditingDocId(null);
              setJustCreatedDocId(null);
              openProjectSpace(effectiveRootId, null);
            }}
          >
            <BookOpenIcon size={13.5} />
            <span>{t("projectSpace:hub.projectOverviewItem")}</span>
          </button>

          <ProjectDocTree
            docs={rootDocs}
            selectedId={activeDoc?.id ?? null}
            query={treeQuery}
            catFilter="all"
            presenceMap={presenceMap}
            pendingProposalCountByDoc={pendingProposalCountByDoc}
            onDismissCitation={(doc, roomId) => dismissDocCitation(doc.id, roomId)}
            onSelect={(doc) => {
              setEditingDocId(null);
              setJustCreatedDocId(null);
              openProjectSpace(effectiveRootId, doc.id);
            }}
            onCreateChild={(parentId, nodeType) =>
              openCreateNode(effectiveRootId, parentId, nodeType)
            }
            onEdit={(doc) => {
              setDrawerTab(null);
              setJustCreatedDocId(null);
              openProjectSpace(effectiveRootId, doc.id);
              setEditingDocId(doc.id);
            }}
            onDelete={handleDeleteDoc}
            onMoveNode={handleMoveNode}
          />
        </div>

        <div
          className={`resize-handle-x ${treePane.dragging ? "active" : ""}`}
          role="separator"
          aria-orientation="vertical"
          {...treePane.handleProps}
        />
      </aside>
    ) : null;

  return (
    <div className="kb-hub-shell" ref={shellRef}>
      {showPinnedSidebar && (
        <aside className="kb-sidebar">
          <div className="kb-sb-header" data-tauri-drag-region>
            <h2 className="kb-sb-title">{t("projectSpace:title")}</h2>
            <div className="kb-sb-head-actions">
              <button
                type="button"
                className="kb-sb-icon-btn"
                title={t("projectSpace:newDoc")}
                aria-label={t("projectSpace:newDoc")}
                disabled={!effectiveRootId}
                onClick={() => effectiveRootId && void handleCreateDocImmediate(effectiveRootId, null)}
              >
                <SquarePenIcon size={13.5} />
              </button>
              <button
                type="button"
                className="kb-sb-icon-btn"
                title={t("common:shell.collapseSidebar")}
                aria-label={t("common:shell.collapseSidebar")}
                onClick={() => toggleFlyoutPinned("projectSpace")}
              >
                <SidebarToggleIcon size={13.5} />
              </button>
            </div>
          </div>

          <KnowledgeSideNav
            searchQuery={query}
            onChangeSearchQuery={setQuery}
            searchInputRef={searchInputRef}
            onCreateDocInWorkspace={(wsId, parentId = null) =>
              void handleCreateDocImmediate(wsId, parentId)
            }
          />

          <div className="kb-sb-footer">
            <button
              type="button"
              className="kb-sb-footer-btn"
              onClick={() => searchInputRef.current?.focus()}
            >
              {t("projectSpace:hub.sidebarFooterHint")}
            </button>
          </div>
        </aside>
      )}

      <div className="kb-hub-stage-col">
        {knowledgeSubView === "experiences" ? (
          <KnowledgeExperienceView
            embedded
            sidebarCollapsed={showRestorePinnedBtn}
            externalQuery={query}
            onExpandSidebar={handleRestorePinnedSidebar}
          />
        ) : !activeDoc ? (
          <KnowledgeProjectOverview
            workspace={rootWorkspace}
            rootDocs={rootDocs}
            childrenMap={childrenMap}
            pendingProposalCountByDoc={pendingProposalCountByDoc}
            directoryOpen={showDirectoryPane}
            directoryPane={renderDirectoryPane()}
            sidebarCollapsed={showRestorePinnedBtn}
            onToggleDirectory={handleToggleDirectory}
            onExpandSidebar={handleRestorePinnedSidebar}
            onSelectDoc={(docId) => openProjectSpace(effectiveRootId, docId)}
            onCreateNode={(parentId, nodeType) =>
              effectiveRootId && openCreateNode(effectiveRootId, parentId, nodeType)
            }
          />
        ) : isEditingActive ? (
          <div className="kb-editor-with-tree">
            {renderDirectoryPane()}
            <div className="kb-editor-with-tree-main">
              <ProjectDocInlineEditor
                key={activeDoc.id}
                doc={activeDoc}
                isNewlyCreated={justCreatedDocId === activeDoc.id}
                rootDocs={rootDocs}
                presence={activePresence}
                breadcrumb={renderInlineBreadcrumb()}
                showToc={showToc}
                onToggleToc={() => setShowToc((v) => !v)}
                onDone={(updated) => {
                  selectProjectSpaceDoc(updated.id);
                  setEditingDocId(null);
                  setJustCreatedDocId(null);
                }}
                onDraftDeleted={(deleted) => {
                  selectProjectSpaceDoc(deleted.parent_id ?? null);
                  setEditingDocId(null);
                  setJustCreatedDocId(null);
                }}
              />
            </div>
          </div>
        ) : isDocFolder(activeDoc) ? (
          <div className="kb-editor-with-tree">
            {renderDirectoryPane()}
            <div className="kb-editor-with-tree-main">
              <ProjectFolderStage
                folder={activeDoc}
                childrenList={activeChildren}
                childrenMap={childrenMap}
                presence={activePresence}
                breadcrumb={renderInlineBreadcrumb()}
                onSelectDoc={(docId) => openProjectSpace(effectiveRootId, docId)}
                onCreateChild={(parentId, nodeType) =>
                  openCreateNode(effectiveRootId, parentId, nodeType)
                }
                onEdit={(docId) => {
                  setDrawerTab(null);
                  setEditingDocId(docId);
                }}
                onDelete={handleDeleteDoc}
                onDismissCitation={dismissDocCitation}
              />
            </div>
          </div>
        ) : (
          <KnowledgeDocStage
            doc={activeDoc}
            rootWorkspace={rootWorkspace}
            ancestors={activeAncestors}
            childrenList={activeChildren}
            childrenMap={childrenMap}
            linkedOrders={linkedOrders}
            pendingProposals={activeDocProposals}
            activeReviewProposal={activeReviewProposal}
            totalLinksCount={totalLinksCount}
            rooms={rooms}
            activeRoomId={activeRoomId}
            presence={activePresence}
            contextWeight={
              activeDoc.context_weight === "core" || activeDoc.context_weight === "excluded"
                ? activeDoc.context_weight
                : "on_demand"
            }
            sidebarCollapsed={showRestorePinnedBtn}
            drawerTab={drawerTab}
            showToc={showToc}
            directoryOpen={showDirectoryPane}
            directoryPane={renderDirectoryPane()}
            onToggleDirectory={handleToggleDirectory}
            onExpandSidebar={handleRestorePinnedSidebar}
            onChangeContextWeight={(w) => void handleChangeContextWeight(w)}
            onToggleDrawerTab={handleToggleDrawerTab}
            onToggleToc={() => setShowToc((v) => !v)}
            onSelectProjectHome={() => openProjectSpace(effectiveRootId, null)}
            onSelectDoc={(docId) => openProjectSpace(effectiveRootId, docId)}
            onCreateChildDoc={(parentId) =>
              void handleCreateDocImmediate(effectiveRootId, parentId)
            }
            onCreateChildFolder={(parentId) =>
              openCreateNode(effectiveRootId, parentId, "folder")
            }
            onCopyMarkdown={(doc) => void handleCopyMarkdown(doc)}
            onEdit={(docId) => {
              setDrawerTab(null);
              setEditingDocId(docId);
            }}
            onDelete={handleDeleteDoc}
            onDismissCitation={dismissDocCitation}
            onJumpToMessage={(roomId, msgId) => void jumpToMessage(roomId, msgId)}
            onOpenWorkOrder={(orderId) => openWorkOrderInHub(orderId, "l1")}
            onAskChiefSelection={handleAskChiefSelection}
            onCreateTaskSelection={handleCreateTaskSelection}
            onAskConfirmSelection={handleAskConfirmSelection}
          />
        )}
      </div>

      {showRevisionDrawer && activeDoc && drawerTab && (
        <>
          <div
            className={`kb-split-divider ${draggingSplit ? "is-dragging" : ""}`}
            role="separator"
            aria-orientation="vertical"
            aria-label={t("projectSpace:hub.drawerTitle")}
            onPointerDown={handleStartDragSplit}
          >
            <div className="kb-split-handle" aria-hidden="true" />
          </div>

          <KnowledgeRevisionDrawer
            doc={activeDoc}
            width={drawerWidth}
            rootWorkspace={rootWorkspace}
            rootDocs={rootDocs}
            linkedOrders={linkedOrders}
            allWorkOrders={workOrders}
            pendingProposals={activeDocProposals}
            reviewTarget={reviewTarget}
            rooms={rooms}
            activeTab={drawerTab}
            contextWeight={
              activeDoc.context_weight === "core" || activeDoc.context_weight === "excluded"
                ? activeDoc.context_weight
                : "on_demand"
            }
            onChangeTab={setDrawerTab}
            onSelectReviewTarget={setReviewTarget}
            onChangeContextWeight={(w) => void handleChangeContextWeight(w)}
            onChangeCategory={handleChangeCategory}
            onAcceptProposal={handleAcceptProposalFromDrawer}
            onRejectProposal={handleRejectProposalFromDrawer}
            onPublishDraft={handlePublishDraftFromDrawer}
            onDiscardDraft={handleDiscardDraftFromDrawer}
            onEditDoc={() => {
              setDrawerTab(null);
              setEditingDocId(activeDoc.id);
            }}
            onDiscussInChat={handleDiscussDocInChat}
            onOpenWorkOrder={(orderId) => openWorkOrderInHub(orderId, "l1")}
            onSelectDoc={(docId) => openProjectSpace(effectiveRootId, docId)}
            onJumpToMessage={(roomId, msgId) => void jumpToMessage(roomId, msgId)}
            onCreateTaskFromDoc={handleCreateTaskFromDoc}
            onClose={() => setDrawerTab(null)}
          />
        </>
      )}
    </div>
  );
};
