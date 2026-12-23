import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

export const ContactsSideList: React.FC = () => {
  const { t } = useTranslation(["contacts", "common"]);
  const agents = useAppStore((s) => s.agents);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const activeAgentId = useAppStore((s) => s.activeAgentId);
  const selectAgent = useAppStore((s) => s.selectAgent);

  const q = searchQuery.trim().toLowerCase();
  const filtered = agents.filter((a) => {
    if (!q) return true;
    const roleLabel = getAgentRoleLabel(a.title, t).toLowerCase();
    return (
      a.name.toLowerCase().includes(q) ||
      a.title.toLowerCase().includes(q) ||
      roleLabel.includes(q) ||
      a.provider.toLowerCase().includes(q) ||
      a.personality.toLowerCase().includes(q)
    );
  });

  return (
    <>
      <div className="list-section-title">
        {t("contacts:sectionTitle", { count: filtered.length })}
      </div>
      {filtered.map((a) => (
        <div
          key={a.id}
          className={`list-item ${a.id === activeAgentId ? "active" : ""}`}
          onClick={() => selectAgent(a.id)}
        >
          <AgentAvatar emoji={a.avatar_emoji} color={a.avatar_color} />
          <div className="list-item-body">
            <div className="list-item-top">
              <span className="list-item-name">{a.name}</span>
              <span className="badge provider">{a.provider}</span>
            </div>
            <div className="list-item-sub">
              {getAgentRoleLabel(a.title, t) || t("contacts:noTitle")} ·{" "}
              {t(`common:sandbox.${a.sandbox_mode}` as never, { defaultValue: a.sandbox_mode })}
            </div>
          </div>
        </div>
      ))}
    </>
  );
};
