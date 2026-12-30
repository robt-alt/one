import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAppStore } from "@/app/store";
import type { AppsMode, SettingsNavId, TasksViewMode } from "@/app/store/types";
import { useGlobalShortcut } from "@/shared/hooks/useGlobalShortcut";
import type { AutomationSubView, NavTab, TeamSubView } from "@/shared/types/domain";

export interface NavLocation {
  tab: NavTab;
  activeRoomId: string | null;
  activeAgentId: string | null;
  teamSubView: TeamSubView;
  activeWorkOrderId: string | null;
  activeWorkOrderLayer: "l1" | "l2";
  tasksViewMode: TasksViewMode;
  knowledgeSubView: "docs" | "experiences";
  knowledgeExpRootFilter: string | null;
  activeProjectSpaceRootId: string | null;
  projectSpaceSelectedDocId: number | null;
  settingsNav: SettingsNavId;
  appsMode: AppsMode;
  automationSubView: AutomationSubView;
  activeWorkflowId: string | null;
  activeWorkflowRunId: string | null;
}

const MAX_HISTORY_ENTRIES = 50;

function locationKey(loc: NavLocation): string {
  switch (loc.tab) {
    case "messages":
      return `messages:${loc.activeRoomId ?? "home"}`;
    case "work":
      return loc.activeWorkOrderId
        ? `work:${loc.activeWorkOrderId}:${loc.activeWorkOrderLayer}`
        : `work:${loc.tasksViewMode}`;
    case "projectSpace":
      if (loc.knowledgeSubView === "experiences") {
        return `projectSpace:exp:${loc.knowledgeExpRootFilter ?? "all"}`;
      }
      return `projectSpace:docs:${loc.activeProjectSpaceRootId ?? "root"}:${loc.projectSpaceSelectedDocId ?? "none"}`;
    case "contacts":
      return `contacts:${loc.teamSubView}:${loc.activeAgentId ?? "none"}`;
    case "settings":
      return `settings:${loc.settingsNav}`;
    case "automation":
      if (loc.activeWorkflowRunId) return `automation:run:${loc.activeWorkflowRunId}`;
      if (loc.activeWorkflowId) return `automation:wf:${loc.activeWorkflowId}`;
      return `automation:${loc.automationSubView}`;
    case "apps":
      return `apps:${loc.appsMode}`;
    default:
      return loc.tab;
  }
}

interface HistoryState {
  entries: NavLocation[];
  index: number;
}

/**
 * Browser-style Back / Forward navigation history for the desktop topbar (`←` / `→` + `Cmd [` / `Cmd ]`).
 * Tracks canonical workspace destinations across Chat, Tasks, Knowledge, Team, Apps, and Settings
 * without coupling history bookkeeping into individual feature slices.
 */
export function useNavigationHistory() {
  const ready = useAppStore((s) => s.ready);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const tab = useAppStore((s) => s.tab);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const activeAgentId = useAppStore((s) => s.activeAgentId);
  const teamSubView = useAppStore((s) => s.teamSubView);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const activeWorkOrderLayer = useAppStore((s) => s.activeWorkOrderLayer);
  const tasksViewMode = useAppStore((s) => s.tasksViewMode);
  const knowledgeSubView = useAppStore((s) => s.knowledgeSubView);
  const knowledgeExpRootFilter = useAppStore((s) => s.knowledgeExpRootFilter);
  const activeProjectSpaceRootId = useAppStore((s) => s.activeProjectSpaceRootId);
  const projectSpaceSelectedDocId = useAppStore((s) => s.projectSpaceSelectedDocId);
  const settingsNav = useAppStore((s) => s.settingsNav);
  const appsMode = useAppStore((s) => s.appsMode);
  const automationSubView = useAppStore((s) => s.automationSubView);
  const activeWorkflowId = useAppStore((s) => s.activeWorkflowId);
  const activeWorkflowRunId = useAppStore((s) => s.activeWorkflowRunId);

  const currentLoc = useMemo<NavLocation>(
    () => ({
      tab,
      activeRoomId,
      activeAgentId,
      teamSubView,
      activeWorkOrderId,
      activeWorkOrderLayer,
      tasksViewMode,
      knowledgeSubView,
      knowledgeExpRootFilter,
      activeProjectSpaceRootId,
      projectSpaceSelectedDocId,
      settingsNav,
      appsMode,
      automationSubView,
      activeWorkflowId,
      activeWorkflowRunId,
    }),
    [
      tab,
      activeRoomId,
      activeAgentId,
      teamSubView,
      activeWorkOrderId,
      activeWorkOrderLayer,
      tasksViewMode,
      knowledgeSubView,
      knowledgeExpRootFilter,
      activeProjectSpaceRootId,
      projectSpaceSelectedDocId,
      settingsNav,
      appsMode,
      automationSubView,
      activeWorkflowId,
      activeWorkflowRunId,
    ]
  );

  const curKey = useMemo(() => locationKey(currentLoc), [currentLoc]);

  const [history, setHistory] = useState<HistoryState>({ entries: [], index: -1 });
  const pendingRestoreKeyRef = useRef<string | null>(null);
  const lastSpaceIdRef = useRef<string>(activeSpaceId);

  useEffect(() => {
    if (lastSpaceIdRef.current !== activeSpaceId) {
      lastSpaceIdRef.current = activeSpaceId;
      pendingRestoreKeyRef.current = null;
      setHistory({ entries: [currentLoc], index: 0 });
    }
  }, [activeSpaceId, currentLoc]);

  useEffect(() => {
    if (!ready) return;

    if (pendingRestoreKeyRef.current !== null) {
      if (pendingRestoreKeyRef.current === curKey) {
        pendingRestoreKeyRef.current = null;
        return;
      }
      pendingRestoreKeyRef.current = null;
    }

    setHistory((prev) => {
      if (prev.index >= 0 && locationKey(prev.entries[prev.index]) === curKey) {
        return prev;
      }
      const nextEntries = prev.entries.slice(0, prev.index + 1);
      nextEntries.push(currentLoc);
      if (nextEntries.length > MAX_HISTORY_ENTRIES) {
        nextEntries.shift();
      }
      return {
        entries: nextEntries,
        index: nextEntries.length - 1,
      };
    });
  }, [ready, curKey, currentLoc]);

  const applyLocation = useCallback((rawTarget: NavLocation) => {
    const state = useAppStore.getState();
    const resolved: NavLocation = { ...rawTarget };

    if (resolved.tab === "messages") {
      if (resolved.activeRoomId && state.rooms.some((r) => r.id === resolved.activeRoomId)) {
        pendingRestoreKeyRef.current = locationKey(resolved);
        void state.selectRoom(resolved.activeRoomId);
      } else {
        resolved.activeRoomId = null;
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.startNewChiefChat();
      }
      return;
    }

    if (resolved.tab === "work") {
      if (
        resolved.activeWorkOrderId &&
        state.workOrders.some((o) => o.id === resolved.activeWorkOrderId)
      ) {
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.openWorkOrderInHub(resolved.activeWorkOrderId, resolved.activeWorkOrderLayer);
      } else {
        resolved.activeWorkOrderId = null;
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.setTab("work");
        state.selectWorkOrder(null);
        state.setTasksViewMode(resolved.tasksViewMode);
      }
      return;
    }

    if (resolved.tab === "projectSpace") {
      if (resolved.knowledgeSubView === "experiences") {
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.openProjectVault(resolved.knowledgeExpRootFilter);
      } else if (
        resolved.activeProjectSpaceRootId &&
        state.workspaces.some((w) => w.id === resolved.activeProjectSpaceRootId)
      ) {
        const docExists =
          resolved.projectSpaceSelectedDocId !== null &&
          state.projectDocs.some((d) => d.id === resolved.projectSpaceSelectedDocId);
        resolved.projectSpaceSelectedDocId = docExists ? resolved.projectSpaceSelectedDocId : null;
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.openProjectSpace(
          resolved.activeProjectSpaceRootId,
          resolved.projectSpaceSelectedDocId
        );
      } else {
        resolved.activeProjectSpaceRootId = null;
        resolved.projectSpaceSelectedDocId = null;
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.setTab("projectSpace");
      }
      return;
    }

    if (resolved.tab === "contacts") {
      const agentExists =
        resolved.activeAgentId !== null &&
        state.agents.some((a) => a.id === resolved.activeAgentId);
      resolved.activeAgentId = agentExists ? resolved.activeAgentId : null;
      pendingRestoreKeyRef.current = locationKey(resolved);
      state.setTab("contacts");
      state.setTeamSubView(resolved.teamSubView);
      if (resolved.activeAgentId) {
        state.selectAgent(resolved.activeAgentId);
      }
      return;
    }

    if (resolved.tab === "settings") {
      pendingRestoreKeyRef.current = locationKey(resolved);
      state.setTab("settings");
      state.setSettingsNav(resolved.settingsNav);
      return;
    }

    if (resolved.tab === "automation") {
      if (
        resolved.activeWorkflowRunId &&
        state.workflowRuns.some((r) => r.id === resolved.activeWorkflowRunId)
      ) {
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.openWorkflowRun(resolved.activeWorkflowRunId);
      } else if (
        resolved.activeWorkflowId &&
        state.workflows.some((w) => w.id === resolved.activeWorkflowId)
      ) {
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.openWorkflowEditor(resolved.activeWorkflowId);
      } else {
        resolved.activeWorkflowId = null;
        resolved.activeWorkflowRunId = null;
        pendingRestoreKeyRef.current = locationKey(resolved);
        state.setAutomationSubView(resolved.automationSubView);
      }
      return;
    }

    if (resolved.tab === "apps") {
      pendingRestoreKeyRef.current = locationKey(resolved);
      state.setTab("apps");
      state.setAppsMode(resolved.appsMode);
      return;
    }

    pendingRestoreKeyRef.current = locationKey(resolved);
    state.setTab(resolved.tab);
  }, []);

  const canGoBack = history.index > 0;
  const canGoForward = history.index >= 0 && history.index < history.entries.length - 1;

  const goBack = useCallback(() => {
    if (history.index <= 0) return;
    const nextIndex = history.index - 1;
    const target = history.entries[nextIndex];
    if (!target) return;
    setHistory((prev) => ({ ...prev, index: nextIndex }));
    applyLocation(target);
  }, [history, applyLocation]);

  const goForward = useCallback(() => {
    if (history.index < 0 || history.index >= history.entries.length - 1) return;
    const nextIndex = history.index + 1;
    const target = history.entries[nextIndex];
    if (!target) return;
    setHistory((prev) => ({ ...prev, index: nextIndex }));
    applyLocation(target);
  }, [history, applyLocation]);

  const canUseShortcut = useCallback(() => {
    const { activeModal, lightboxUrl } = useAppStore.getState();
    return !activeModal && !lightboxUrl;
  }, []);

  useGlobalShortcut("[", goBack, {
    mod: true,
    enabled: canGoBack,
    shouldTrigger: canUseShortcut,
  });

  useGlobalShortcut("]", goForward, {
    mod: true,
    enabled: canGoForward,
    shouldTrigger: canUseShortcut,
  });

  return {
    canGoBack,
    canGoForward,
    goBack,
    goForward,
  };
}
