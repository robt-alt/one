import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Memory, MemoryReviewAction, Room } from "@/shared/types/domain";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

interface RoomExperiencesTabProps {
  room: Room;
  onCloseDrawer: () => void;
}

export const RoomExperiencesTab: React.FC<RoomExperiencesTabProps> = ({
  room,
  onCloseDrawer,
}) => {
  const { t } = useTranslation(["chat", "vault", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const memories = useAppStore((s) => s.memories);
  const openProjectVault = useAppStore((s) => s.openProjectVault);
  const toast = useAppStore((s) => s.toast);
  const agentNameById = useMemo(
    () => new Map(agents.map((a) => [a.id, a.name])),
    [agents]
  );

  const [busyId, setBusyId] = useState<string | null>(null);
  const isDissolved = Boolean(room.dissolved_at);

  const rootWs = useMemo(
    () => resolveRootWorkspace(workspaces, room.workspace_id),
    [workspaces, room.workspace_id]
  );
  const rootWsId = rootWs?.id || room.workspace_id || "";

  const { pendingList, projectApprovedList, globalApprovedList } = useMemo(() => {
    const memberIds = new Set(room.members.map((mem) => mem.id));
    const pending: Memory[] = [];
    const projectApproved: Memory[] = [];
    const globalApproved: Memory[] = [];
    for (const m of memories) {
      if (m.status === "dismissed") continue;
      if (m.status === "pending") {
        if (
          (rootWsId && m.root_workspace_id === rootWsId) ||
          (m.scope === "agent" && m.agent_id && memberIds.has(m.agent_id))
        ) {
          pending.push(m);
        }
        continue;
      }
      if (!m.enabled) continue;
      if (m.scope === "project" && rootWsId && m.root_workspace_id === rootWsId) {
        projectApproved.push(m);
      } else if (m.scope === "global" || (m.scope === "agent" && m.agent_id && memberIds.has(m.agent_id))) {
        globalApproved.push(m);
      }
    }
    return {
      pendingList: pending,
      projectApprovedList: projectApproved,
      globalApprovedList: globalApproved,
    };
  }, [memories, rootWsId, room.members]);

  const handleQuickReview = async (mem: Memory, action: MemoryReviewAction) => {
    if (busyId || isDissolved) return;
    setBusyId(mem.id);
    try {
      await ipc.reviewMemory(
        mem.id,
        action,
        action === "approve_project" ? rootWsId : null
      );
      if (action === "approve_agent") {
        const ownerName = (mem.agent_id && agentNameById.get(mem.agent_id)) || "";
        toast(t("vault:memories.approvedAgentToast", { name: ownerName }));
      } else if (action === "approve_project") {
        toast(t("vault:memories.approvedProjectToast"));
      } else if (action === "approve_global") {
        toast(t("vault:memories.approvedGlobalToast"));
      } else {
        toast(t("vault:memories.dismissedToast"));
      }
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleOpenVault = () => {
    onCloseDrawer();
    openProjectVault(rootWsId || null);
  };

  return (
    <div className="memory-tab-body">
      <div className="memory-phase-banner">
        <div className="memory-phase-banner-top">
          <div className="memory-phase-title-wrap">
            <span className="memory-phase-label">
              {rootWs
                ? t("chat:memoryDrawer.experiences.bannerProjectTitle", {
                    project: rootWs.name,
                  })
                : t("chat:memoryDrawer.experiences.bannerDefaultTitle")}
            </span>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={handleOpenVault}
          >
            {t("chat:memoryDrawer.experiences.openVaultBtn")}
          </button>
        </div>
        <p className="memory-phase-hint">
          {t("chat:memoryDrawer.experiences.bannerStats", {
            pending: pendingList.length,
            project: projectApprovedList.length,
            global: globalApprovedList.length,
          })}
        </p>
      </div>

      {pendingList.length > 0 && (
        <div className="memory-exp-section">
          <div className="memory-exp-section-head">
            <span>{t("chat:memoryDrawer.experiences.pendingHeading")}</span>
            <span className="vault-pending-pill">{pendingList.length}</span>
          </div>
          <div className="milestone-list">
            {pendingList.map((m) => {
              const isBusy = busyId === m.id;
              const ownerName = (m.agent_id && agentNameById.get(m.agent_id)) || "";
              return (
                <div key={m.id} className="milestone-card is-pending-exp">
                  <div className="milestone-card-head">
                    <div className="milestone-card-title-row">
                      <span className="milestone-card-title">{m.title}</span>
                      {ownerName && (
                        <span className="vault-scope-tag is-agent">
                          {t("vault:memories.agentTag", { name: ownerName })}
                        </span>
                      )}
                      {m.evidence_count > 1 && (
                        <span className="vault-evidence-badge">
                          {t("vault:memories.evidenceCount", { count: m.evidence_count })}
                        </span>
                      )}
                    </div>
                  </div>
                  <div className="milestone-card-summary">{m.content}</div>
                  {!isDissolved && (
                    <div className="milestone-card-footer">
                      <div className="memory-exp-quick-actions">
                        {m.agent_id && ownerName && (
                          <button
                            type="button"
                            className="btn btn-primary btn-sm"
                            disabled={isBusy}
                            onClick={() => void handleQuickReview(m, "approve_agent")}
                          >
                            {t("vault:memories.approveAgentBtn", { name: ownerName })}
                          </button>
                        )}
                        <button
                          type="button"
                          className={`btn btn-sm ${m.agent_id && ownerName ? "" : "btn-primary"}`}
                          disabled={isBusy}
                          onClick={() => void handleQuickReview(m, "approve_project")}
                        >
                          {t("vault:memories.approveProjectBtn")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={isBusy}
                          onClick={() => void handleQuickReview(m, "approve_global")}
                        >
                          {t("vault:memories.approveGlobalBtn")}
                        </button>
                        <button
                          type="button"
                          className="drawer-text-action is-danger"
                          disabled={isBusy}
                          onClick={() => void handleQuickReview(m, "dismiss")}
                        >
                          {t("vault:memories.dismissBtn")}
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      <div className="memory-exp-section">
        <div className="memory-exp-section-head">
          <span>{t("chat:memoryDrawer.experiences.effectiveHeading")}</span>
          <span className="memory-tab-count">
            {projectApprovedList.length + globalApprovedList.length}
          </span>
        </div>

        {projectApprovedList.length === 0 && globalApprovedList.length === 0 ? (
          <div className="memory-empty-state">
            <div className="memory-empty-title">
              {t("chat:memoryDrawer.experiences.emptyTitle")}
            </div>
            <div className="memory-empty-desc">
              {t("chat:memoryDrawer.experiences.emptyDesc")}
            </div>
          </div>
        ) : (
          <div className="milestone-list">
            {[...projectApprovedList, ...globalApprovedList].map((m) => {
              const ownerName = (m.agent_id && agentNameById.get(m.agent_id)) || "";
              const scopeLabel =
                m.scope === "global"
                  ? t("vault:memories.globalTag")
                  : m.scope === "agent"
                    ? t("vault:memories.agentTag", { name: ownerName })
                    : t("vault:memories.projectTag");
              return (
                <div key={m.id} className="milestone-card">
                  <div className="milestone-card-head">
                    <div className="milestone-card-title-row">
                      <span
                        className={`milestone-seq-badge ${m.scope === "global" ? "is-weekly" : ""}`}
                      >
                        {scopeLabel}
                      </span>
                      <span className="milestone-card-title">{m.title}</span>
                    </div>
                    {m.evidence_count > 1 && (
                      <span className="vault-evidence-badge">
                        {t("vault:memories.evidenceCount", { count: m.evidence_count })}
                      </span>
                    )}
                  </div>
                  <div className="milestone-card-summary">{m.content}</div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
