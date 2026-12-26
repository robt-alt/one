import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AgentRoomsSection } from "@/features/contacts/AgentRoomsSection";
import { ipc } from "@/shared/api/ipcClient";
import { FEATURE_FLAGS } from "@/shared/config/features";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

export const ContactDetail: React.FC = () => {
  const { t } = useTranslation(["contacts", "common"]);
  const agents = useAppStore((s) => s.agents);
  const activeAgentId = useAppStore((s) => s.activeAgentId);
  const rooms = useAppStore((s) => s.rooms);
  const memories = useAppStore((s) => s.memories);
  const skills = useAppStore((s) => s.skills);
  const providers = useAppStore((s) => s.providers);
  const remoteNodes = useAppStore((s) => s.remoteNodes);
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);

  const openDmWithAgent = useAppStore((s) => s.openDmWithAgent);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const agent = agents.find((a) => a.id === activeAgentId) || agents[0] || null;
  if (!agent) {
    return (
      <div className="detail-view">
        <div className="detail-shell">
          <div className="empty-inline">{t("contacts:emptySelect")}</div>
        </div>
      </div>
    );
  }

  const prov = providers.find((p) => p.id === agent.provider);
  const localNode = remoteNodes.find((n) => n.is_local);
  const rawNodeId = (agent.node_id || "").trim();
  const isRemoteBound = Boolean(
    rawNodeId && rawNodeId !== "local" && rawNodeId !== localNode?.node_id
  );
  const boundNode = isRemoteBound
    ? remoteNodes.find((n) => n.node_id === rawNodeId && !n.is_local) || null
    : null;
  const isExecutionReady = isRemoteBound
    ? Boolean(
        boundNode?.online &&
          (boundNode.providers.length === 0 || boundNode.providers.includes(agent.provider))
      )
    : Boolean(prov?.available);
  const isDefaultAdmin = agent.id === defaultAdminId;
  const myRooms = rooms.filter((r) => r.members.some((m) => m.id === agent.id));
  const myMemories = memories.filter(
    (m) => m.scope === "agent" && m.agent_id === agent.id && m.status === "approved"
  );
  const activeSkills = skills.filter(
    (s) => s.enabled && (agent.enabled_skills.length === 0 || agent.enabled_skills.includes(s.id))
  );

  return (
    <div className="detail-view">
      <div className="detail-shell">
        <div className="detail-card">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 16, flexWrap: "wrap" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 14 }}>
              <AgentAvatar emoji={agent.avatar_emoji} color={agent.avatar_color} size="lg" />
              <div>
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <h2 style={{ margin: 0, fontSize: 19 }}>{agent.name}</h2>
                  {isDefaultAdmin && <span className="badge admin-gold">{t("contacts:defaultAdminTag")}</span>}
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 6, marginTop: 6, flexWrap: "wrap" }}>
                  {agent.title && <span className="badge">{getAgentRoleLabel(agent.title, t)}</span>}
                  {agent.personality && <span className="badge primary">{agent.personality}</span>}
                  <span className="badge provider">{prov?.label || agent.provider}</span>
                  {isRemoteBound && (
                    <span className={`badge ${boundNode?.online ? "ok" : "warn"}`}>
                      🖥 {boundNode ? boundNode.node_name : rawNodeId} ·{" "}
                      {boundNode?.online
                        ? t("contacts:modal.hostNodeOnline")
                        : t("contacts:modal.hostNodeOffline")}
                    </span>
                  )}
                  <span className="badge">
                    {t(`common:sandbox.${agent.sandbox_mode}` as never, { defaultValue: agent.sandbox_mode })}
                  </span>
                  <span className={`badge ${isExecutionReady ? "ok" : "err"}`}>
                    {isExecutionReady ? t("common:status.available") : t("common:status.unavailable")}
                  </span>
                </div>
              </div>
            </div>

            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void openDmWithAgent(agent.id)}
              >
                {t("contacts:actions.startDm")}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => openModal({ type: "agent", existing: agent })}
              >
                {t("contacts:actions.edit")}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => openModal({ type: "createGroup" })}
              >
                {t("contacts:actions.newGroup")}
              </button>
              {!isDefaultAdmin && (
                <button
                  type="button"
                  className="btn btn-danger-ghost"
                  onClick={() =>
                    openModal({
                      type: "confirm",
                      title: t("contacts:actions.delete"),
                      message: t("contacts:modal.deleteConfirm", { name: agent.name }),
                      danger: true,
                      confirmLabel: t("common:actions.delete"),
                      onConfirm: async () => {
                        await ipc.deleteAgent(agent.id);
                        toast(t("contacts:modal.deleted", { name: agent.name }));
                      },
                    })
                  }
                >
                  {t("contacts:actions.delete")}
                </button>
              )}
            </div>
          </div>

          <div className="stat-row">
            <div className="stat-box">
              <div className="stat-val">{myRooms.length}</div>
              <div className="stat-label">{t("contacts:stats.roomsCount")}</div>
            </div>
            {FEATURE_FLAGS.VAULT_ENABLED && (
              <>
                <div className="stat-box">
                  <div className="stat-val">{myMemories.length}</div>
                  <div className="stat-label">{t("contacts:stats.memoriesCount")}</div>
                </div>
                <div className="stat-box">
                  <div className="stat-val">{activeSkills.length}</div>
                  <div className="stat-label">{t("contacts:stats.skillsCount")}</div>
                </div>
              </>
            )}
          </div>
        </div>

        <div className="detail-card">
          <div className="section-head">
            <h3>{t("contacts:sections.rolePrompt")}</h3>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => openModal({ type: "agent", existing: agent })}
            >
              {t("common:actions.edit")}
            </button>
          </div>
          <div style={{ fontSize: 13.5, lineHeight: 1.65, color: "var(--text-sub)", whiteSpace: "pre-wrap" }}>
            {agent.role_prompt || t("contacts:sections.noPrompt")}
          </div>
        </div>

        <AgentRoomsSection agent={agent} rooms={myRooms} />

        {FEATURE_FLAGS.VAULT_ENABLED && (
          <>
            <div className="detail-card">
              <div className="section-head">
                <h3>{t("contacts:sections.personalMemories")}</h3>
              </div>
              <div className="card-grid">
                {myMemories.length === 0 ? (
                  <div className="empty-inline">{t("contacts:sections.noMemories")}</div>
                ) : (
                  myMemories.map((m) => (
                    <div key={m.id} className="item-card">
                      <div className="item-card-title">{m.title}</div>
                      <div className="item-card-body">{m.content}</div>
                    </div>
                  ))
                )}
              </div>
            </div>

            <div className="detail-card">
              <div className="section-head">
                <h3>{t("contacts:sections.skills", { count: activeSkills.length })}</h3>
              </div>
              <div className="card-grid">
                {activeSkills.length === 0 ? (
                  <div className="empty-inline">{t("contacts:sections.noSkills")}</div>
                ) : (
                  activeSkills.map((sk) => (
                    <div key={sk.id} className="item-card">
                      <div className="item-card-title">🧩 {sk.name}</div>
                      <div className="item-card-body">{sk.description || sk.instructions}</div>
                    </div>
                  ))
                )}
              </div>
            </div>
          </>
        )}
      </div>
    </div>
  );
};
