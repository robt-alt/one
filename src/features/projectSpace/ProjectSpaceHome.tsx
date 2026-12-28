import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { ProjectDoc, ProjectDocCategory, Workspace } from "@/shared/types/domain";
import { BookOpenIcon, ChevronRightIcon, FileTextIcon, FolderIcon } from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";
import {
  buildDocPathMap,
  countReadableDocs,
  isDocFolder,
  isDocPublished,
} from "@/shared/utils/projectDocTree";
import { buildWorkspaceChildrenMap } from "@/shared/utils/workspaceTree";

const FILTER_TABS: Array<"all" | ProjectDocCategory> = [
  "all",
  "design",
  "contract",
  "decision",
  "experience",
  "note",
];

export const ProjectSpaceHome: React.FC = () => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const memories = useAppStore((s) => s.memories);
  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const setKnowledgeSubView = useAppStore((s) => s.setKnowledgeSubView);

  const pendingExperiencesCount = useMemo(
    () => memories.filter((m) => m.status === "pending").length,
    [memories]
  );

  const [query, setQuery] = useState("");
  const [catFilter, setCatFilter] = useState<"all" | ProjectDocCategory>("all");

  const rootProjects = useMemo(() => {
    const childrenMap = buildWorkspaceChildrenMap(workspaces);
    return childrenMap.get("") || [];
  }, [workspaces]);

  const docsByRoot = useMemo(() => {
    const map = new Map<string, ProjectDoc[]>();
    for (const ws of rootProjects) {
      map.set(ws.id, []);
    }
    for (const d of projectDocs) {
      if (!map.has(d.root_workspace_id)) {
        map.set(d.root_workspace_id, []);
      }
      map.get(d.root_workspace_id)!.push(d);
    }
    return map;
  }, [rootProjects, projectDocs]);

  const totalReadableDocs = useMemo(() => countReadableDocs(projectDocs), [projectDocs]);

  const q = query.trim().toLowerCase();
  const isFiltering = Boolean(q) || catFilter !== "all";

  // Cross-project search results grouped by root project.
  const searchGroups = useMemo(() => {
    if (!isFiltering) return [];
    const groups: Array<{
      ws: Workspace;
      matches: Array<{ doc: ProjectDoc; path: string }>;
    }> = [];

    for (const ws of rootProjects) {
      const wsDocs = docsByRoot.get(ws.id) || [];
      const pathMap = buildDocPathMap(wsDocs);
      const matches: Array<{ doc: ProjectDoc; path: string }> = [];

      for (const d of wsDocs) {
        if (!isDocPublished(d)) continue;
        const folder = isDocFolder(d);
        if (catFilter !== "all" && (folder || d.category !== catFilter)) {
          continue;
        }
        const path = pathMap.get(d.id) || d.title;
        if (
          !q ||
          d.title.toLowerCase().includes(q) ||
          d.summary.toLowerCase().includes(q) ||
          d.content.toLowerCase().includes(q) ||
          path.toLowerCase().includes(q) ||
          ws.name.toLowerCase().includes(q)
        ) {
          matches.push({ doc: d, path });
        }
      }

      if (matches.length > 0) {
        groups.push({ ws, matches });
      }
    }
    return groups;
  }, [isFiltering, rootProjects, docsByRoot, q, catFilter]);

  const totalMatchCount = useMemo(
    () => searchGroups.reduce((sum, g) => sum + g.matches.length, 0),
    [searchGroups]
  );

  return (
    <div className="pspace-home">
      <header className="pspace-home-top" data-tauri-drag-region>
        <div className="pspace-home-head-row" data-tauri-drag-region>
          <div className="pspace-header-left">
            <div className="kb-hub-switcher">
              <button type="button" className="kb-hub-tab active">
                <BookOpenIcon size={15} />
                <span>{t("projectSpace:knowledgeHub.tabDocs")}</span>
              </button>
              <button
                type="button"
                className="kb-hub-tab"
                onClick={() => setKnowledgeSubView("experiences", null)}
              >
                <span>{t("projectSpace:knowledgeHub.tabExperiences")}</span>
                {pendingExperiencesCount > 0 && (
                  <span className="kb-pending-pill">
                    {t("projectSpace:knowledgeHub.pendingBadge", {
                      count: pendingExperiencesCount,
                    })}
                  </span>
                )}
              </button>
            </div>
            <span className="badge">
              {t("projectSpace:home.summaryBadge", {
                projects: rootProjects.length,
                docs: totalReadableDocs,
              })}
            </span>
          </div>

          <div className="pspace-home-search-wrap">
            <input
              type="text"
              className="pspace-home-search-input"
              value={query}
              placeholder={t("projectSpace:home.searchAllPlaceholder")}
              onChange={(e) => setQuery(e.target.value)}
            />
            {query && (
              <button
                type="button"
                className="pspace-home-search-clear"
                aria-label={t("common:actions.clear")}
                onClick={() => setQuery("")}
              >
                ✕
              </button>
            )}
          </div>
        </div>

        <div className="pspace-home-filter-row">
          <div className="pspace-cat-tabs">
            {FILTER_TABS.map((cat) => (
              <button
                key={cat}
                type="button"
                className={`pspace-cat-pill ${catFilter === cat ? "active" : ""}`}
                onClick={() => setCatFilter(cat)}
              >
                {t(`projectSpace:categories.${cat}`)}
              </button>
            ))}
          </div>

          {isFiltering && (
            <div className="pspace-home-match-bar">
              <span>{t("projectSpace:home.matchCount", { count: totalMatchCount })}</span>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setQuery("");
                  setCatFilter("all");
                }}
              >
                {t("common:actions.clear")}
              </button>
            </div>
          )}
        </div>
      </header>

      <div className="pspace-home-body">
        {isFiltering ? (
          searchGroups.length === 0 ? (
            <div className="pspace-home-empty-search">
              <div className="pspace-empty-icon">
                <BookOpenIcon size={24} />
              </div>
              <p>{t("projectSpace:emptySearch")}</p>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setQuery("");
                  setCatFilter("all");
                }}
              >
                {t("common:actions.clear")}
              </button>
            </div>
          ) : (
            <div className="pspace-search-groups">
              {searchGroups.map(({ ws, matches }) => (
                <section key={ws.id} className="pspace-search-group">
                  <div className="pspace-search-group-head">
                    <button
                      type="button"
                      className="pspace-search-group-title"
                      onClick={() => openProjectSpace(ws.id)}
                    >
                      <BookOpenIcon size={15} />
                      <span>{ws.name}</span>
                      <span className="pspace-meta-chip">{matches.length}</span>
                    </button>
                  </div>

                  <div className="pspace-search-results-grid">
                    {matches.map(({ doc, path }) => {
                      const folder = isDocFolder(doc);
                      return (
                        <button
                          key={doc.id}
                          type="button"
                          className="pspace-child-card"
                          onClick={() => openProjectSpace(ws.id, doc.id)}
                        >
                          <div className="pspace-child-card-head">
                            <span
                              className={`ptree-icon ${
                                folder ? "folder" : `doc cat-${doc.category}`
                              }`}
                            >
                              {folder ? <FolderIcon size={15} /> : <FileTextIcon size={15} />}
                            </span>
                            <span className="pspace-child-card-title">{doc.title}</span>
                          </div>
                          {path !== doc.title && (
                            <div className="pspace-search-result-path">{path}</div>
                          )}
                          <div className="pspace-child-card-meta">
                            {folder ? (
                              <span className="pspace-meta-chip">
                                {t("projectSpace:outline.folderBadge")}
                              </span>
                            ) : (
                              <>
                                <span className={`pspace-cat-tag cat-${doc.category}`}>
                                  {t(`projectSpace:categories.${doc.category}` as never, {
                                    defaultValue: doc.category,
                                  })}
                                </span>
                                <span className="pspace-meta-chip">
                                  {t("projectSpace:docIdBadge", { id: doc.id })}
                                </span>
                                <span className="pspace-meta-chip">
                                  {t("projectSpace:versionBadge", { version: doc.version })}
                                </span>
                              </>
                            )}
                            <span className="pspace-meta-text">
                              {formatTimestamp(doc.updated_at)}
                            </span>
                          </div>
                          {doc.summary && (
                            <div className="pspace-child-card-sum">{doc.summary}</div>
                          )}
                        </button>
                      );
                    })}
                  </div>
                </section>
              ))}
            </div>
          )
        ) : (
          <div className="pspace-project-grid">
            {rootProjects.map((ws) => {
              const wsDocs = docsByRoot.get(ws.id) || [];
              const readableCount = countReadableDocs(wsDocs);

              return (
                <button
                  key={ws.id}
                  type="button"
                  className="pspace-proj-card-compact"
                  onClick={() => openProjectSpace(ws.id)}
                >
                  <div className="pspace-proj-card-icon">
                    <BookOpenIcon size={18} />
                  </div>
                  <div className="pspace-proj-card-title-block">
                    <h2>{ws.name}</h2>
                    <div className="pspace-proj-card-sub">
                      {t("projectSpace:docCount", { count: readableCount })}
                    </div>
                  </div>
                  <span className="pspace-proj-card-chevron" aria-hidden="true">
                    <ChevronRightIcon size={15} />
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
