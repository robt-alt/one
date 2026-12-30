import type {
  Agent,
  AppUpdateState,
  DownloadTaskState,
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
  MaintenanceRunState,
  ProviderInfo,
  ProviderInstallState,
  Room,
  WorkOrder,
} from "@/shared/types/domain";

export type TaskCategory = "chat" | "install" | "download" | "maintenance" | "execution" | "sync" | string;
export type TaskStatus = "running" | "done" | "error" | "cancelled";

export interface BackgroundTaskItem {
  id: string;
  sourceId: string;
  category: TaskCategory;
  title: string;
  subtitle?: string;
  status: TaskStatus;
  /** Determinate progress 0..100; omit for animated indeterminate bar while running. */
  progress?: number;
  startedAt?: number;
  /** Optional emoji or short icon token rendered inside the task badge. */
  icon?: string;
  /** Jump directly to the chat / modal / settings card owning this task. */
  onLocate?: () => void;
  locateLabel?: string;
  /** Optional live stop/cancel action directly from the Task Center. */
  onCancel?: () => Promise<void> | void;
  cancelLabel?: string;
  /** Optional dismiss action for finished/errored tasks. */
  onDismiss?: () => void;
}

export interface TaskCollectSnapshot {
  rooms: Room[];
  agents: Agent[];
  providers: ProviderInfo[];
  thinkingByRoom: Record<string, string[]>;
  roomBusyStartedAt: Record<string, number>;
  liveTraces: Record<number, Record<string, LiveThinkingEntry>>;
  adminRoutingByTrace: Record<number, LiveAdminRoutingEntry>;
  providerInstallStates: Record<string, ProviderInstallState>;
  providerInstallStartedAt: Record<string, number>;
  downloadState: DownloadTaskState | null;
  maintenanceState: MaintenanceRunState | null;
  maintenanceStartedAt: number;
  appUpdateState: AppUpdateState | null;
  appUpdateStartedAt: number;
  workOrders: WorkOrder[];
  workOrderStartedAt: Record<string, number>;
  /** Map of `orderId -> dismissedUpdatedAt` for finished/errored work orders dismissed from Task Center. */
  dismissedWorkOrders: Record<string, number>;
}

export interface TaskCollectActions {
  openRoom: (roomId: string) => void;
  stopRoom: (roomId: string) => Promise<void>;
  openProviderSetup: (providerId: string) => void;
  dismissProviderInstall: (providerId: string) => void;
  openSettings: () => void;
  cancelLocalDownload: () => Promise<void>;
  dismissLocalDownload: () => void;
  dismissMaintenance: () => void;
  dismissAppUpdate: () => void;
  openWorkOrder: (orderId: string) => void;
  dismissWorkOrder: (orderId: string, stamp: number) => void;
}

export interface TaskSource {
  id: string;
  category: TaskCategory;
  collect: (snapshot: TaskCollectSnapshot, actions: TaskCollectActions) => BackgroundTaskItem[];
}
