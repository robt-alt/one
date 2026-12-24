import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { FolderIcon, GlobeIcon, PuzzleIcon } from "@/shared/ui/Icons";

export const VaultSideList: React.FC = () => {
  const { t } = useTranslation("vault");
  const vaultSelection = useAppStore((s) => s.vaultSelection);
  const setVaultSelection = useAppStore((s) => s.setVaultSelection);
  const workspaces = useAppStore((s) => s.workspaces);
  const memories = useAppStore((s) => s.memories);
  const skills = useAppStore((s) => s.skills);
  const searchQuery = useAppStore((s) => s.searchQuery);

  const q = searchQuery.trim().toLowerCase();

  const rootProjects = useMemo(
    () => workspaces.filter((w) => !w.parent_id),
    [workspaces]
  );

  const { globalApprovedCount, globalPendingCount, projectStats, matchingSkillsCount } =
    useMemo(() => {
      const rootIdSet = new Set(rootProjects.map((w) => w.id));
      let gApproved = 0;
      let gPending = 0;
      const stats: Record<string, { approved: number; pending: number }> = {};
      for (const rp of rootProjects) {
        stats[rp.id] = { approved: 0, pending: 0 };
      }
      for (const m of memories) {
        if (m.status === "dismissed") continue;
        if (
          q &&
          !m.title.toLowerCase().includes(q) &&
          !m.content.toLowerCase().includes(q) &&
          !m.tags.some((tag) => tag.toLowerCase().includes(q))
        ) {
          continue;
        }
        if (m.status === "pending") {
          if (m.root_workspace_id && rootIdSet.has(m.root_workspace_id)) {
            stats[m.root_workspace_id].pending += 1;
          } else {
            gPending += 1;
          }
          continue;
        }
        if (m.scope === "project" && m.root_workspace_id && rootIdSet.has(m.root_workspace_id)) {
          stats[m.root_workspace_id].approved += 1;
        } else if (m.scope === "global" || m.scope === "agent") {
          gApproved += 1;
        }
      }
      const matchedSkills = q
        ? skills.filter(
            (s) =>
              s.name.toLowerCase().includes(q) ||
              s.description.toLowerCase().includes(q) ||
              s.instructions.toLowerCase().includes(q)
          ).length
        : skills.length;
      return {
        globalApprovedCount: gApproved,
        globalPendingCount: gPending,
        projectStats: stats,
        matchingSkillsCount: matchedSkills,
      };
    }, [memories, q, rootProjects, skills]);

  const visibleProjects = useMemo(() => {
    if (!q) return rootProjects;
    return rootProjects.filter((ws) => {
      const st = projectStats[ws.id] || { approved: 0, pending: 0 };
      const isSelected =
        vaultSelection.kind === "project" && vaultSelection.rootWorkspaceId === ws.id;
      return (
        isSelected ||
        ws.name.toLowerCase().includes(q) ||
        st.approved > 0 ||
        st.pending > 0
      );
    });
  }, [projectStats, q, rootProjects, vaultSelection]);

  return (
    <div className="vault-side-list">
      <div className="vault-side-section-label">{t("sidebar.experiencesGroup")}</div>

      <button
        type="button"
        className={`list-item vault-side-item ${vaultSelection.kind === "global" ? "active" : ""}`}
        onClick={() => setVaultSelection({ kind: "global" })}
      >
        <div className="vault-side-avatar is-global">
          <GlobeIcon size={17} />
        </div>
        <div className="list-item-body">
          <div className="list-item-top">
            <span className="list-item-name">{t("sidebar.globalItem")}</span>
            <div className="vault-side-badges">
              {globalPendingCount > 0 && (
                <span className="vault-pending-pill">
                  {t("sidebar.pendingBadge", { count: globalPendingCount })}
                </span>
              )}
              {globalApprovedCount > 0 && (
                <span className="vault-side-count">{globalApprovedCount}</span>
              )}
            </div>
          </div>
          <div className="list-item-sub">{t("sidebar.globalDesc")}</div>
        </div>
      </button>

      {visibleProjects.map((ws) => {
        const st = projectStats[ws.id] || { approved: 0, pending: 0 };
        const isActive =
          vaultSelection.kind === "project" && vaultSelection.rootWorkspaceId === ws.id;
        return (
          <button
            key={ws.id}
            type="button"
            className={`list-item vault-side-item ${isActive ? "active" : ""}`}
            onClick={() => setVaultSelection({ kind: "project", rootWorkspaceId: ws.id })}
          >
            <div className="vault-side-avatar is-project">
              <FolderIcon size={17} />
            </div>
            <div className="list-item-body">
              <div className="list-item-top">
                <span className="list-item-name">{ws.name}</span>
                <div className="vault-side-badges">
                  {st.pending > 0 && (
                    <span className="vault-pending-pill">
                      {t("sidebar.pendingBadge", { count: st.pending })}
                    </span>
                  )}
                  {st.approved > 0 && (
                    <span className="vault-side-count">{st.approved}</span>
                  )}
                </div>
              </div>
              <div className="list-item-sub">
                {st.pending > 0
                  ? t("sidebar.projectSubPending", {
                      approved: st.approved,
                      pending: st.pending,
                    })
                  : t("sidebar.projectSubApproved", { approved: st.approved })}
              </div>
            </div>
          </button>
        );
      })}

      <div className="vault-side-section-label is-spaced">{t("sidebar.skillsGroup")}</div>

      <button
        type="button"
        className={`list-item vault-side-item ${vaultSelection.kind === "skills" ? "active" : ""}`}
        onClick={() => setVaultSelection({ kind: "skills" })}
      >
        <div className="vault-side-avatar is-skills">
          <PuzzleIcon size={17} />
        </div>
        <div className="list-item-body">
          <div className="list-item-top">
            <span className="list-item-name">{t("tabs.skills")}</span>
            {matchingSkillsCount > 0 && (
              <span className="vault-side-count">{matchingSkillsCount}</span>
            )}
          </div>
          <div className="list-item-sub">{t("tabs.skillsDesc")}</div>
        </div>
      </button>
    </div>
  );
};
