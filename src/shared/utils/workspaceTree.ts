import type { Workspace } from "@/shared/types/domain";

/** Group workspaces by parent_id (key `""` holds top-level projects).
 * Unknown or cyclic parents safely fall back to root so rendering never loops. */
export function buildWorkspaceChildrenMap(workspaces: Workspace[]): Map<string, Workspace[]> {
  const byId = new Map(workspaces.map((w) => [w.id, w]));
  const map = new Map<string, Workspace[]>();
  map.set("", []);
  for (const w of workspaces) {
    map.set(w.id, []);
  }

  for (const w of workspaces) {
    let pid = (w.parent_id || "").trim();
    if (!pid || pid === w.id || !byId.has(pid) || w.is_default) {
      pid = "";
    } else {
      // Break any defensive cycle before grouping.
      let cursor = pid;
      let hops = 0;
      while (cursor && hops < 64) {
        if (cursor === w.id) {
          pid = "";
          break;
        }
        cursor = (byId.get(cursor)?.parent_id || "").trim();
        hops += 1;
      }
    }
    map.get(pid)!.push(w);
  }
  return map;
}

/** Build a full display path map (e.g. `萌态 / 订单`) for every workspace id. */
export function buildWorkspacePathMap(workspaces: Workspace[]): Map<string, string> {
  const byId = new Map(workspaces.map((w) => [w.id, w]));
  const result = new Map<string, string>();
  for (const w of workspaces) {
    const parts: string[] = [w.name];
    const visited = new Set<string>([w.id]);
    let pid = (w.parent_id || "").trim();
    while (pid && !visited.has(pid)) {
      const parent = byId.get(pid);
      if (!parent) break;
      visited.add(pid);
      parts.unshift(parent.name);
      pid = (parent.parent_id || "").trim();
    }
    result.set(w.id, parts.join(" / "));
  }
  return result;
}

/** Collect a workspace id and all of its descendant workspace ids (for cycle-safe parent pickers). */
export function getDescendantWorkspaceIds(workspaces: Workspace[], rootId: string): Set<string> {
  const childrenMap = buildWorkspaceChildrenMap(workspaces);
  const ids = new Set<string>([rootId]);
  const stack = [rootId];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    for (const child of childrenMap.get(cur) || []) {
      if (!ids.has(child.id)) {
        ids.add(child.id);
        stack.push(child.id);
      }
    }
  }
  return ids;
}

/** Collect all ancestor workspace ids for a given workspace (used to auto-expand tree branches). */
export function getAncestorWorkspaceIds(workspaces: Workspace[], wsId: string): string[] {
  const byId = new Map(workspaces.map((w) => [w.id, w]));
  const out: string[] = [];
  const visited = new Set<string>([wsId]);
  let pid = (byId.get(wsId)?.parent_id || "").trim();
  while (pid && !visited.has(pid) && byId.has(pid)) {
    visited.add(pid);
    out.push(pid);
    pid = (byId.get(pid)?.parent_id || "").trim();
  }
  return out;
}

/** Resolve the top-level Root Project owning any workspace id in the hierarchy. */
export function resolveRootWorkspace(
  workspaces: Workspace[],
  wsId: string | null | undefined
): Workspace | null {
  if (!workspaces.length) return null;
  const byId = new Map(workspaces.map((w) => [w.id, w]));
  let cur = wsId ? byId.get(wsId) : undefined;
  if (!cur) {
    return workspaces.find((w) => w.is_default) || workspaces[0] || null;
  }
  const visited = new Set<string>([cur.id]);
  let pid = (cur.parent_id || "").trim();
  while (pid && !visited.has(pid)) {
    const parent = byId.get(pid);
    if (!parent) break;
    visited.add(pid);
    cur = parent;
    pid = (parent.parent_id || "").trim();
  }
  return cur;
}

/** Return DFS-ordered `<Select>` options formatted with full hierarchy paths (`萌态 / 订单`). */
export function buildWorkspaceSelectOptions(
  workspaces: Workspace[],
  excludeIds?: Set<string>
): Array<{ value: string; label: string }> {
  const childrenMap = buildWorkspaceChildrenMap(workspaces);
  const pathMap = buildWorkspacePathMap(workspaces);
  const options: Array<{ value: string; label: string }> = [];

  const walk = (parentId: string) => {
    for (const ws of childrenMap.get(parentId) || []) {
      if (excludeIds?.has(ws.id)) continue;
      options.push({
        value: ws.id,
        label: pathMap.get(ws.id) || ws.name,
      });
      walk(ws.id);
    }
  };
  walk("");
  return options;
}
