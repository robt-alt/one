import { appUpdateTaskSource } from "@/features/tasks/sources/appUpdateTaskSource";
import { chatTurnsTaskSource } from "@/features/tasks/sources/chatTurnsSource";
import { localRuntimeDownloadTaskSource } from "@/features/tasks/sources/localRuntimeDownloadSource";
import { maintenanceTaskSource } from "@/features/tasks/sources/maintenanceTaskSource";
import { providerInstallTaskSource } from "@/features/tasks/sources/providerInstallSource";
import { workOrderTaskSource } from "@/features/tasks/sources/workOrderTaskSource";
import type {
  BackgroundTaskItem,
  TaskCollectActions,
  TaskCollectSnapshot,
  TaskSource,
  TaskStatus,
} from "@/features/tasks/types";

/**
 * Single Open-Closed registration point for all background task sources.
 * Adding future P2 Worktree executions, verify commands, or cloud sync tasks only requires
 * adding one `TaskSource` under `sources/` and registering it here.
 */
export const TASK_SOURCES: readonly TaskSource[] = [
  chatTurnsTaskSource,
  workOrderTaskSource,
  providerInstallTaskSource,
  localRuntimeDownloadTaskSource,
  appUpdateTaskSource,
  maintenanceTaskSource,
];

const STATUS_RANK: Record<TaskStatus, number> = {
  running: 0,
  error: 1,
  done: 2,
  cancelled: 3,
};

export interface AggregatedTasks {
  tasks: BackgroundTaskItem[];
  runningCount: number;
  errorCount: number;
  finishedCount: number;
}

export function collectAllTasks(
  snapshot: TaskCollectSnapshot,
  actions: TaskCollectActions
): AggregatedTasks {
  const tasks: BackgroundTaskItem[] = [];
  for (const source of TASK_SOURCES) {
    tasks.push(...source.collect(snapshot, actions));
  }

  tasks.sort((a, b) => {
    const rankDiff = STATUS_RANK[a.status] - STATUS_RANK[b.status];
    if (rankDiff !== 0) return rankDiff;
    return (b.startedAt || 0) - (a.startedAt || 0);
  });

  let runningCount = 0;
  let errorCount = 0;
  let finishedCount = 0;
  for (const t of tasks) {
    if (t.status === "running") runningCount += 1;
    else {
      if (t.onDismiss) finishedCount += 1;
      if (t.status === "error") errorCount += 1;
    }
  }

  return { tasks, runningCount, errorCount, finishedCount };
}
