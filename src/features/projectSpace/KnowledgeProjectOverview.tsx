import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { DocContextWeight } from "@/app/store";
import type { ProjectDoc, ProjectDocNodeType, Workspace } from "@/shared/types/domain";
import {
  BookOpenIcon,
  FileTextIcon,
  FolderIcon,
  FolderPlusIcon,
  PlusIcon,
  SidebarToggleIcon,
} from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";
import {
  countReadableDocs,
  getDocDisplayTitle,
  isDocDraftOnly,
  isDocFolder,
} from "@/shared/utils/projectDocTree";

export interface KnowledgeProjectOverviewProps {
  workspace: Workspace | null;
  rootDocs: ProjectDoc[];
  childrenMap: Map<number | null, ProjectDoc[]>;
  pendingProposalCountByDoc?: Map<number, number>;
  directoryOpen: boolean;
  directoryPane?: React.ReactNode;
  sidebarCollapsed: boolean;
  onToggleDirectory?: () => void;
  onExpandSidebar: () => void;
  onSelectDoc: (docId: number) => void;
  onCreateNode: (parentId: number | null, nodeType: ProjectDocNodeType) => void;
}

/**
 * Yuque-style Project Knowledge Base Overview:
 * Displayed whenever a project is clicked (before drilling into a specific doc),
 * showing project metadata and the structured top-level directory catalog with nested children.
 */
export const KnowledgeProjectOverview: React.FC<KnowledgeProjectOverviewProps> = ({
  workspace,
  rootDocs,
  childrenMap,
  pendingProposalCountByDoc,
  directoryOpen,
  directoryPane,
  sidebarCollapsed,
  onToggleDirectory,
  onExpandSidebar,
  onSelectDoc,
  onCreateNode,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);

  const topLevelNodes = useMemo(() => childrenMap.get(null) || [], [childrenMap]);
  const readableDocCount = useMemo(() => countReadableDocs(rootDocs), [rootDocs]);
  const folderCount = useMemo(
    () => rootDocs.filter((d) => isDocFolder(d)).length,
    [rootDocs]
  );

  const projectName = workspace?.name || t("projectSpace:title");

  const renderTocItem = (doc: ProjectDoc, depth: number): React.ReactNode => {
    const folder = isDocFolder(doc);
    const children = childrenMap.get(doc.id) || [];
    const weight: DocContextWeight =
      doc.context_weight === "core" || doc.context_weight === "excluded"
        ? doc.context_weight
        : "on_demand";
    const hasPending = !folder && (Boolean(doc.has_draft) || isDocDraftOnly(doc));
    const proposalCount = !folder ? pendingProposalCountByDoc?.get(doc.id) || 0 : 0;

    return (
      <div key={doc.id} className={`kb-yuque-node depth-${Math.min(depth, 3)}`}>
        <button
          type="button"
          className={`kb-yuque-row ${folder ? "is-folder" : "is-doc"}`}
          style={{ paddingLeft: depth * 22 }}
          onClick={() => onSelectDoc(doc.id)}
        >
          <span className="kb-yuque-row-left">
            <span className={`kb-yuque-ico ${folder ? "is-folder" : ""}`} aria-hidden="true">
              {folder ? <FolderIcon size={14} /> : <FileTextIcon size={13.5} />}
            </span>
            <span className="kb-yuque-row-title">{getDocDisplayTitle(doc)}</span>
            {!folder && weight === "core" && (
              <span
                className="kb-sb-dot is-green"
                title={t("projectSpace:hub.weightCore")}
                aria-hidden="true"
              />
            )}
            {proposalCount > 0 ? (
              <span className="kb-status-pill is-amber">
                {t("projectSpace:hub.revisionBtnCount", { count: proposalCount })}
              </span>
            ) : hasPending ? (
              <span className="kb-status-pill is-amber">
                {t("projectSpace:inline.draftBadge")}
              </span>
            ) : null}
          </span>

          <span className="kb-yuque-leader" aria-hidden="true" />

          <span className="kb-yuque-row-meta">
            {folder
              ? t("projectSpace:outline.childCount", { count: children.length })
              : formatTimestamp(doc.updated_at)}
          </span>
        </button>

        {children.length > 0 && depth < 2 && (
          <div className="kb-yuque-children">
            {children.map((ch) => renderTocItem(ch, depth + 1))}
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="kb-doc-stage">
      {/* 54px Top Header */}
      <header className="kb-stage-header" data-tauri-drag-region>
        <div className="kb-stage-header-left">
          {sidebarCollapsed ? (
            <button
              type="button"
              className="kb-expand-sb-btn"
              title={t("common:shell.expandSidebar")}
              aria-label={t("common:shell.expandSidebar")}
              onClick={onExpandSidebar}
            >
              <SidebarToggleIcon size={14} />
            </button>
          ) : onToggleDirectory && rootDocs.length > 0 ? (
            <button
              type="button"
              className={`kb-expand-sb-btn ${directoryOpen ? "is-active" : ""}`}
              title={t("projectSpace:outline.title")}
              aria-label={t("projectSpace:outline.title")}
              onClick={onToggleDirectory}
            >
              <SidebarToggleIcon size={14} />
            </button>
          ) : null}

          <nav className="kb-breadcrumb" aria-label="Breadcrumb">
            <span className="kb-crumb-cur">{projectName}</span>
          </nav>
        </div>

        <div className="kb-stage-header-right">
          <button
            type="button"
            className="kb-ctrl-btn"
            onClick={() => onCreateNode(null, "folder")}
          >
            <FolderPlusIcon size={13} />
            <span>{t("projectSpace:newFolder")}</span>
          </button>
          <button
            type="button"
            className="kb-ctrl-btn is-dark"
            onClick={() => onCreateNode(null, "doc")}
          >
            <PlusIcon size={13} />
            <span>{t("projectSpace:newDoc")}</span>
          </button>
        </div>
      </header>

      {/* Main Split: Left Directory Tree + Centered Yuque Catalog Overview */}
      <div className="kb-stage-main">
        {directoryPane}

        <div className="kb-paper-scroll">
          <div className="kb-paper-sheet kb-yuque-overview">
            <div className="kb-yuque-hero">
              <div className="kb-yuque-hero-icon">
                <BookOpenIcon size={20} />
              </div>
              <div className="kb-yuque-hero-meta">
                <h1 className="kb-paper-title">{projectName}</h1>
                <div className="kb-paper-meta-line">
                  <span>{t("projectSpace:docCount", { count: readableDocCount })}</span>
                  {folderCount > 0 && (
                    <>
                      <span className="kb-meta-sep">·</span>
                      <span>{t("projectSpace:home.folderCount", { count: folderCount })}</span>
                    </>
                  )}
                  {workspace?.description?.trim() && (
                    <>
                      <span className="kb-meta-sep">·</span>
                      <span>{workspace.description.trim()}</span>
                    </>
                  )}
                </div>
              </div>
            </div>

            <div className="kb-paper-divider" />

            {topLevelNodes.length === 0 ? (
              <div className="kb-yuque-empty">
                <p>{t("projectSpace:emptyHint")}</p>
                <div className="kb-empty-actions">
                  <button
                    type="button"
                    className="kb-rev-btn-secondary"
                    onClick={() => onCreateNode(null, "folder")}
                  >
                    {t("projectSpace:newFolder")}
                  </button>
                  <button
                    type="button"
                    className="kb-rev-btn-primary"
                    onClick={() => onCreateNode(null, "doc")}
                  >
                    {t("projectSpace:newDoc")}
                  </button>
                </div>
              </div>
            ) : (
              <section className="kb-yuque-catalog">
                <div className="kb-yuque-catalog-head">
                  <h2>{t("projectSpace:hub.projectCatalogTitle")}</h2>
                  <span className="kb-yuque-catalog-count">
                    {t("projectSpace:hub.topLevelCount", { count: topLevelNodes.length })}
                  </span>
                </div>

                <div className="kb-yuque-list">
                  {topLevelNodes.map((node) => renderTocItem(node, 0))}
                </div>
              </section>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
