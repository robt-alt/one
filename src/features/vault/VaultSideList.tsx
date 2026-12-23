import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { FolderIcon } from "@/shared/ui/Icons";

export const VaultSideList: React.FC = () => {
  const { t } = useTranslation("vault");
  const vaultSelection = useAppStore((s) => s.vaultSelection);
  const setVaultSelection = useAppStore((s) => s.setVaultSelection);
  const workspaces = useAppStore((s) => s.workspaces);
  const memories = useAppStore((s) => s.memories);
  const skillsCount = useAppStore((s) => s.skills.length);

  const rootProjects = useMemo(
    () => workspaces.filter((w) => !w.parent_id),
    [workspaces]
  );

  const { globalApprovedCount, globalPendingCount, projectStats } = useMemo(() => {
    const rootIdSet = new Set(rootProjects.map((w) => w.id));
    let gApproved = 0;
    let gPending = 0;
    const stats: Record<string, { approved: number; pending: number }> = {};
    for (const rp of rootProjects) {
      stats[rp.id] = { approved: 0, pending: 0 };
    }
    for (const m of memories) {
      if (m.status === "dismissed") continue;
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
      } else {
        gApproved += 1;
      }
    }
    return {
      globalApprovedCount: gApproved,
      globalPendingCount: gPending,
      projectStats: stats,
    };
  }, [memories, rootProjects]);

  return (
    <div className="vault-side-list">
      <div className="vault-side-section-label">{t("sidebar.experiencesGroup")}</div>

      <button
        type="button"
        className={`list-item vault-side-item ${vaultSelection.kind === "global" ? "active" : ""}`}
        onClick={() => setVaultSelection({ kind: "global" })}
      >
        <div className="avatar vault-side-avatar is-global">🌐</div>
        <div className="list-item-body">
          <div className="list-item-top">
            <span className="list-item-name">{t("sidebar.globalItem")}</span>
            <div className="vault-side-badges">
              {globalPendingCount > 0 && (
                <span className="vault-pending-pill">
                  {t("sidebar.pendingBadge", { count: globalPendingCount })}
                </span>
              )}
              <span className="badge">{globalApprovedCount}</span>
            </div>
          </div>
          <div className="list-item-sub">{t("sidebar.globalDesc")}</div>
        </div>
      </button>

      {rootProjects.map((ws) => {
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
            <div className="avatar vault-side-avatar is-project">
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
                  <span className="badge">{st.approved}</span>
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
        <div className="avatar vault-side-avatar is-skills">🧩</div>
        <div className="list-item-body">
          <div className="list-item-top">
            <span className="list-item-name">{t("tabs.skills")}</span>
            <span className="badge">{skillsCount}</span>
          </div>
          <div className="list-item-sub">{t("tabs.skillsDesc")}</div>
        </div>
      </button>
    </div>
  );
};
