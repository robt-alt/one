import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { PuzzleIcon } from "@/shared/ui/Icons";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

interface ContactsSideListProps {
  onItemActivated?: () => void;
}

export const ContactsSideList: React.FC<ContactsSideListProps> = ({ onItemActivated }) => {
  const { t } = useTranslation(["contacts", "common"]);
  const agents = useAppStore((s) => s.agents);
  const providers = useAppStore((s) => s.providers);
  const remoteNodes = useAppStore((s) => s.remoteNodes);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const activeAgentId = useAppStore((s) => s.activeAgentId);
  const teamSubView = useAppStore((s) => s.teamSubView);
  const setTab = useAppStore((s) => s.setTab);
  const selectAgent = useAppStore((s) => s.selectAgent);
  const setTeamSubView = useAppStore((s) => s.setTeamSubView);

  const readyCliCount = providers.filter((p) => p.installed && p.auth_status !== "needs_auth").length;

  const localNodeId = remoteNodes.find((n) => n.is_local)?.node_id || "";
  const resolveRemoteNode = (rawId?: string) => {
    const clean = (rawId || "").trim();
    if (!clean || clean === "local" || clean === localNodeId) return null;
    return remoteNodes.find((n) => n.node_id === clean && !n.is_local) || {
      node_id: clean,
      node_name: clean,
      online: false,
    };
  };

  const q = searchQuery.trim().toLowerCase();
  const filtered = agents.filter((a) => {
    if (!q) return true;
    const roleLabel = getAgentRoleLabel(a.title, t).toLowerCase();
    const remoteNode = resolveRemoteNode(a.node_id);
    return (
      a.name.toLowerCase().includes(q) ||
      a.title.toLowerCase().includes(q) ||
      roleLabel.includes(q) ||
      a.provider.toLowerCase().includes(q) ||
      a.personality.toLowerCase().includes(q) ||
      (remoteNode ? remoteNode.node_name.toLowerCase().includes(q) : false)
    );
  });

  return (
    <>
      <div className="team-side-entry-group">
        <button
          type="button"
          className={`team-side-entry ${teamSubView === "cli" ? "active" : ""}`}
          onClick={() => {
            setTab("contacts");
            setTeamSubView("cli");
            onItemActivated?.();
          }}
        >
          <span className="team-side-entry-left">
            <PuzzleIcon size={15} />
            <span>{t("contacts:subNav.cli")}</span>
          </span>
          <span className="team-side-entry-count">
            {readyCliCount}/{providers.length}
          </span>
        </button>
      </div>

      <div className="list-section-title">
        {t("contacts:sectionTitle", { count: filtered.length })}
      </div>
      {filtered.map((a) => {
        const remoteNode = resolveRemoteNode(a.node_id);
        return (
          <div
            key={a.id}
            className={`list-item ${teamSubView === "agents" && a.id === activeAgentId ? "active" : ""}`}
            onClick={() => {
              setTab("contacts");
              selectAgent(a.id);
              onItemActivated?.();
            }}
          >
            <AgentAvatar emoji={a.avatar_emoji} color={a.avatar_color} />
            <div className="list-item-body">
              <div className="list-item-top">
                <span className="list-item-name">{a.name}</span>
                <span className="badge provider">{a.provider}</span>
              </div>
              <div className="list-item-sub">
                {getAgentRoleLabel(a.title, t) || t("contacts:noTitle")} ·{" "}
                {remoteNode
                  ? `🖥 ${remoteNode.node_name}`
                  : t(`common:sandbox.${a.sandbox_mode}` as never, { defaultValue: a.sandbox_mode })}
              </div>
            </div>
          </div>
        );
      })}
    </>
  );
};
