import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { WorkArtifact } from "@/shared/types/domain";
import { ChevronRightIcon, FolderIcon } from "@/shared/ui/Icons";
import { formatFileSize } from "@/shared/utils/formatters";

interface WorkArtifactTreeProps {
  artifacts: WorkArtifact[];
  selectedPath: string | null;
  onSelect: (relativePath: string) => void;
}

interface DirTreeNode {
  kind: "dir";
  /** Stable key relative to the stripped common root (e.g. `lib` or `src/infra/work`). */
  pathKey: string;
  name: string;
  children: ArtifactTreeNode[];
  fileCount: number;
}

interface FileTreeNode {
  kind: "file";
  name: string;
  artifact: WorkArtifact;
}

type ArtifactTreeNode = DirTreeNode | FileTreeNode;

interface MutableDir {
  name: string;
  pathKey: string;
  dirs: Map<string, MutableDir>;
  files: FileTreeNode[];
}

function detectCommonDirPrefix(artifacts: WorkArtifact[]): string {
  if (artifacts.length === 0) return "";
  let shared: string | null = null;
  for (const art of artifacts) {
    const norm = art.relative_path.replace(/\\/g, "/").replace(/^\.\//, "");
    const slash = norm.indexOf("/");
    if (slash <= 0 || slash >= norm.length - 1) return "";
    const seg = norm.slice(0, slash);
    if (shared === null) shared = seg;
    else if (shared !== seg) return "";
  }
  return shared ? `${shared}/` : "";
}

function finalizeDir(raw: MutableDir, compactSingleChild: boolean): DirTreeNode {
  // Compact chains of single-child folders (e.g. `src/` -> `infra/` -> `work/` => `src/infra/work`)
  // just like VS Code & GitHub PR file trees so deep hierarchies never clip filenames.
  let cur = raw;
  let mergedName = raw.name;
  let mergedKey = raw.pathKey;
  if (compactSingleChild) {
    while (cur.files.length === 0 && cur.dirs.size === 1) {
      const onlyChild = cur.dirs.values().next().value as MutableDir;
      mergedName = mergedName ? `${mergedName}/${onlyChild.name}` : onlyChild.name;
      mergedKey = onlyChild.pathKey;
      cur = onlyChild;
    }
  }

  const childDirs = Array.from(cur.dirs.values())
    .map((d) => finalizeDir(d, true))
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
  const childFiles = [...cur.files].sort((a, b) =>
    a.name.localeCompare(b.name, undefined, { sensitivity: "base" })
  );

  const children: ArtifactTreeNode[] = [...childDirs, ...childFiles];
  const fileCount =
    childFiles.length + childDirs.reduce((sum, d) => sum + d.fileCount, 0);

  return {
    kind: "dir",
    pathKey: mergedKey,
    name: mergedName,
    children,
    fileCount,
  };
}

function buildArtifactTree(
  artifacts: WorkArtifact[],
  commonPrefix: string
): ArtifactTreeNode[] {
  const root: MutableDir = { name: "", pathKey: "", dirs: new Map(), files: [] };

  for (const art of artifacts) {
    const norm = art.relative_path.replace(/\\/g, "/").replace(/^\.\//, "");
    const rel =
      commonPrefix && norm.startsWith(commonPrefix)
        ? norm.slice(commonPrefix.length)
        : norm;
    const parts = rel.split("/").filter(Boolean);
    if (parts.length === 0) continue;

    let cur = root;
    let accKey = "";
    for (let i = 0; i < parts.length - 1; i += 1) {
      const seg = parts[i];
      accKey = accKey ? `${accKey}/${seg}` : seg;
      let next = cur.dirs.get(seg);
      if (!next) {
        next = { name: seg, pathKey: accKey, dirs: new Map(), files: [] };
        cur.dirs.set(seg, next);
      }
      cur = next;
    }
    const fileName = parts[parts.length - 1];
    cur.files.push({ kind: "file", name: fileName, artifact: art });
  }

  return finalizeDir(root, false).children;
}

/**
 * Collapsible IDE-style directory tree for inspecting a WorkUnit's changed artifacts.
 * Strips a single shared project root prefix into the header badge and compacts single-child
 * intermediate folders so nested files stay readable inside a compact side column.
 */
export const WorkArtifactTree: React.FC<WorkArtifactTreeProps> = ({
  artifacts,
  selectedPath,
  onSelect,
}) => {
  const { t } = useTranslation("work");
  const [collapsedDirs, setCollapsedDirs] = useState<Record<string, boolean>>({});

  const commonPrefix = useMemo(() => detectCommonDirPrefix(artifacts), [artifacts]);
  const treeNodes = useMemo(
    () => buildArtifactTree(artifacts, commonPrefix),
    [artifacts, commonPrefix]
  );

  // Ensure ancestor folders of a programmatically selected artifact (e.g. clicked from ExecutionTimeline)
  // are automatically expanded so the highlighted file is always visible.
  useEffect(() => {
    if (!selectedPath) return;
    const norm = selectedPath.replace(/\\/g, "/").replace(/^\.\//, "");
    const rel =
      commonPrefix && norm.startsWith(commonPrefix)
        ? norm.slice(commonPrefix.length)
        : norm;
    const parts = rel.split("/").filter(Boolean);
    if (parts.length <= 1) return;

    setCollapsedDirs((prev) => {
      let changed = false;
      const next = { ...prev };
      let acc = "";
      for (let i = 0; i < parts.length - 1; i += 1) {
        acc = acc ? `${acc}/${parts[i]}` : parts[i];
        if (next[acc]) {
          delete next[acc];
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [selectedPath, commonPrefix]);

  const toggleDir = (pathKey: string) => {
    setCollapsedDirs((prev) => ({ ...prev, [pathKey]: !prev[pathKey] }));
  };

  const renderNodes = (nodes: ArtifactTreeNode[], depth: number): React.ReactNode =>
    nodes.map((node) => {
      if (node.kind === "dir") {
        const isCollapsed = Boolean(collapsedDirs[node.pathKey]);
        return (
          <div key={`dir:${node.pathKey}`} className="wk-tree-group">
            <button
              type="button"
              className="wk-tree-dir-row"
              style={{ paddingLeft: 8 + depth * 14 }}
              title={`${commonPrefix}${node.pathKey}/`}
              onClick={() => toggleDir(node.pathKey)}
            >
              <span className={`wk-tree-chev ${!isCollapsed ? "is-open" : ""}`}>
                <ChevronRightIcon size={11} />
              </span>
              <span className="wk-tree-folder-ico">
                <FolderIcon size={13} />
              </span>
              <span className="wk-tree-dir-name">{node.name}</span>
              {isCollapsed && <span className="wk-tree-dir-cnt">{node.fileCount}</span>}
            </button>
            {!isCollapsed && (
              <div className="wk-tree-children">
                {renderNodes(node.children, depth + 1)}
              </div>
            )}
          </div>
        );
      }

      const art = node.artifact;
      const isSelected = selectedPath === art.relative_path;
      return (
        <button
          key={`file:${art.checkpoint_id}:${art.relative_path}`}
          type="button"
          className={`wk-tree-file-row ${isSelected ? "active" : ""}`}
          style={{ paddingLeft: 10 + depth * 14 }}
          title={art.relative_path}
          onClick={() => onSelect(art.relative_path)}
        >
          <span className={`wk-chg-dot is-${art.change_kind}`}>
            {art.change_kind === "added"
              ? "A"
              : art.change_kind === "deleted"
                ? "D"
                : "M"}
          </span>
          <span className="wk-tree-file-name">{node.name}</span>
          <span className="wk-art-size">{formatFileSize(art.size_bytes) || ""}</span>
        </button>
      );
    });

  return (
    <div className="wk-art-list">
      <div className="wk-art-list-head">
        <span>{t("detail.artifactsTitle", { count: artifacts.length })}</span>
        {commonPrefix && (
          <span className="wk-art-root-tag" title={commonPrefix}>
            {commonPrefix}
          </span>
        )}
      </div>
      {artifacts.length === 0 ? (
        <div className="wk-art-empty">{t("detail.noArtifacts")}</div>
      ) : (
        <div className="wk-tree-scroll">{renderNodes(treeNodes, 0)}</div>
      )}
    </div>
  );
};
