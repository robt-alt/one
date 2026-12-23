import type React from "react";
import { useTranslation } from "react-i18next";
import { DocPresenceBanner } from "@/features/projectSpace/DocPresenceBar";
import type { DocPresenceSummary } from "@/features/projectSpace/docPresence";
import { ProjectSpaceChildGrid } from "@/features/projectSpace/ProjectSpaceChildGrid";
import type { ProjectDoc, ProjectDocNodeType } from "@/shared/types/domain";
import { FolderIcon } from "@/shared/ui/Icons";
import { formatFullDateTime } from "@/shared/utils/formatters";

export interface ProjectFolderStageProps {
  folder: ProjectDoc;
  childrenList: ProjectDoc[];
  childrenMap: Map<number | null, ProjectDoc[]>;
  presence: DocPresenceSummary | null;
  breadcrumb: React.ReactNode;
  onSelectDoc: (docId: number) => void;
  onCreateChild: (parentId: number, nodeType: ProjectDocNodeType) => void;
  onEdit: (docId: number) => void;
  onDelete: (doc: ProjectDoc) => void;
  onDismissCitation: (docId: number, roomId?: string | null) => void;
}

/**
 * Folder overview stage inside ProjectSpaceView.
 */
export const ProjectFolderStage: React.FC<ProjectFolderStageProps> = ({
  folder,
  childrenList,
  childrenMap,
  presence,
  breadcrumb,
  onSelectDoc,
  onCreateChild,
  onEdit,
  onDelete,
  onDismissCitation,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);

  return (
    <div className="pdoc-editor-stage">
      <div className="pdoc-stage-topbar">
        <div className="pdoc-stage-topbar-left">{breadcrumb}</div>
        <div className="pdoc-stage-topbar-right">
          {childrenList.length > 0 && (
            <>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => onCreateChild(folder.id, "doc")}
              >
                ＋ {t("projectSpace:newChildDoc")}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => onCreateChild(folder.id, "folder")}
              >
                ＋ {t("projectSpace:newChildFolder")}
              </button>
            </>
          )}
          <button type="button" className="btn btn-sm" onClick={() => onEdit(folder.id)}>
            {t("common:actions.edit")}
          </button>
          <button
            type="button"
            className="btn btn-sm btn-danger-ghost"
            onClick={() => onDelete(folder)}
          >
            {t("common:actions.delete")}
          </button>
        </div>
      </div>

      <div className="pdoc-stage-main">
        <div className="pdoc-paper-scroll">
          <article className="pdoc-paper-sheet">
            <div className="pspace-folder-title-row">
              <span className="pspace-folder-badge-icon">
                <FolderIcon size={20} />
              </span>
              <h2 className="pdoc-paper-title">{folder.title}</h2>
            </div>
            <div className="pspace-reader-meta" style={{ marginBottom: 14 }}>
              <span className="pspace-meta-chip">{t("projectSpace:outline.folderBadge")}</span>
              <span className="pspace-meta-text">
                {t("projectSpace:outline.childCount", { count: childrenList.length })}
              </span>
              <span className="pspace-meta-text">{formatFullDateTime(folder.updated_at)}</span>
            </div>

            {presence && (
              <DocPresenceBanner
                summary={presence}
                currentVersion={folder.version}
                onDismiss={() => onDismissCitation(folder.id, presence.dismissRoomId)}
              />
            )}

            {folder.summary && <div className="pspace-reader-summary">{folder.summary}</div>}

            <div className="pspace-children-section">
              {childrenList.length === 0 ? (
                <div className="pspace-folder-empty">
                  <div className="pspace-folder-empty-icon">
                    <FolderIcon size={24} />
                  </div>
                  <p>{t("projectSpace:outline.folderEmpty")}</p>
                  <div className="pspace-folder-empty-btns">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => onCreateChild(folder.id, "folder")}
                    >
                      ＋ {t("projectSpace:newChildFolder")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={() => onCreateChild(folder.id, "doc")}
                    >
                      ＋ {t("projectSpace:newChildDoc")}
                    </button>
                  </div>
                </div>
              ) : (
                <>
                  <div className="pspace-children-heading">
                    {t("projectSpace:outline.childrenSectionTitle", { count: childrenList.length })}
                  </div>
                  <ProjectSpaceChildGrid
                    childrenList={childrenList}
                    childrenMap={childrenMap}
                    onSelect={onSelectDoc}
                  />
                </>
              )}
            </div>
          </article>
        </div>
      </div>
    </div>
  );
};
