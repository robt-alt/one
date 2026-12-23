import type React from "react";
import { useTranslation } from "react-i18next";
import type { ProjectDoc } from "@/shared/types/domain";
import { FileTextIcon, FolderIcon } from "@/shared/ui/Icons";
import { isDocFolder } from "@/shared/utils/projectDocTree";

export interface ProjectSpaceChildGridProps {
  childrenList: ProjectDoc[];
  childrenMap: Map<number | null, ProjectDoc[]>;
  onSelect: (docId: number) => void;
}

/**
 * Shared card grid displaying direct child folders and documents under a Project Space node.
 */
export const ProjectSpaceChildGrid: React.FC<ProjectSpaceChildGridProps> = ({
  childrenList,
  childrenMap,
  onSelect,
}) => {
  const { t } = useTranslation(["projectSpace"]);

  return (
    <div className="pspace-child-grid">
      {childrenList.map((child) => {
        const childFolder = isDocFolder(child);
        const grandChildren = childrenMap.get(child.id) || [];
        return (
          <button
            key={child.id}
            type="button"
            className="pspace-child-card"
            onClick={() => onSelect(child.id)}
          >
            <div className="pspace-child-card-head">
              <span className={`ptree-icon ${childFolder ? "folder" : `doc cat-${child.category}`}`}>
                {childFolder ? <FolderIcon size={15} /> : <FileTextIcon size={15} />}
              </span>
              <span className="pspace-child-card-title">{child.title}</span>
            </div>
            <div className="pspace-child-card-meta">
              {childFolder ? (
                <>
                  <span className="pspace-meta-chip">{t("projectSpace:outline.folderBadge")}</span>
                  <span className="pspace-meta-text">
                    {t("projectSpace:outline.childCount", { count: grandChildren.length })}
                  </span>
                </>
              ) : (
                <>
                  <span className={`pspace-cat-tag cat-${child.category}`}>
                    {t(`projectSpace:categories.${child.category}` as never, {
                      defaultValue: child.category,
                    })}
                  </span>
                  <span className="pspace-meta-chip">
                    {t("projectSpace:docIdBadge", { id: child.id })}
                  </span>
                  <span className="pspace-meta-chip">
                    {t("projectSpace:versionBadge", { version: child.version })}
                  </span>
                </>
              )}
            </div>
            {child.summary && <div className="pspace-child-card-sum">{child.summary}</div>}
          </button>
        );
      })}
    </div>
  );
};
