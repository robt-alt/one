import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";

export const VaultView: React.FC = () => {
  const { t } = useTranslation(["vault", "common"]);
  const vaultSubTab = useAppStore((s) => s.vaultSubTab);
  const memories = useAppStore((s) => s.memories);
  const skills = useAppStore((s) => s.skills);
  const agents = useAppStore((s) => s.agents);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const q = searchQuery.trim().toLowerCase();

  if (vaultSubTab === "memories") {
    const filtered = memories.filter(
      (m) => !q || m.title.toLowerCase().includes(q) || m.content.toLowerCase().includes(q)
    );
    return (
      <div className="detail-view">
        <div className="detail-shell">
          <div className="detail-card">
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
              <div>
                <h2 style={{ margin: 0, fontSize: 19 }}>{t("vault:memories.heading")}</h2>
                <div style={{ fontSize: 12.5, color: "var(--text-sub)", marginTop: 4 }}>
                  {t("vault:memories.subtitle")}
                </div>
              </div>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => openModal({ type: "memory", existing: null })}
              >
                ＋ {t("vault:memories.addBtn")}
              </button>
            </div>

            <div className="card-grid" style={{ marginTop: 16 }}>
              {filtered.length === 0 ? (
                <div className="empty-inline">{t("vault:memories.empty")}</div>
              ) : (
                filtered.map((m) => {
                  const owner = m.agent_id ? agents.find((a) => a.id === m.agent_id)?.name : "";
                  return (
                    <div key={m.id} className="item-card" style={{ opacity: m.enabled ? 1 : 0.55 }}>
                      <div className="item-card-head">
                        <span className="item-card-title">{m.title}</span>
                        <span className={`badge ${m.scope === "global" ? "primary" : ""}`}>
                          {m.scope === "global"
                            ? t("vault:memories.globalTag")
                            : t("vault:memories.agentTag", { name: owner || "" })}
                        </span>
                      </div>
                      <div className="item-card-body">{m.content}</div>
                      <div className="item-card-actions">
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => void ipc.updateMemory(m.id, { enabled: !m.enabled })}
                        >
                          {m.enabled ? t("vault:memories.disable") : t("vault:memories.enable")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => openModal({ type: "memory", existing: m })}
                        >
                          {t("common:actions.edit")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger-ghost"
                          onClick={() =>
                            openModal({
                              type: "confirm",
                              title: t("common:actions.delete"),
                              message: t("vault:memories.deleteConfirm", { title: m.title }),
                              danger: true,
                              confirmLabel: t("common:actions.delete"),
                              onConfirm: async () => {
                                await ipc.deleteMemory(m.id);
                                toast(t("vault:memories.deleted"));
                              },
                            })
                          }
                        >
                          {t("common:actions.delete")}
                        </button>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          </div>
        </div>
      </div>
    );
  }

  const filteredSkills = skills.filter(
    (s) =>
      !q ||
      s.name.toLowerCase().includes(q) ||
      s.description.toLowerCase().includes(q) ||
      s.instructions.toLowerCase().includes(q)
  );

  return (
    <div className="detail-view">
      <div className="detail-shell">
        <div className="detail-card">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
            <div>
              <h2 style={{ margin: 0, fontSize: 19 }}>{t("vault:skills.heading")}</h2>
              <div style={{ fontSize: 12.5, color: "var(--text-sub)", marginTop: 4 }}>
                {t("vault:skills.subtitle")}
              </div>
            </div>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => openModal({ type: "skill", existing: null })}
            >
              ＋ {t("vault:skills.addBtn")}
            </button>
          </div>

          <div className="card-grid" style={{ marginTop: 16 }}>
            {filteredSkills.length === 0 ? (
              <div className="empty-inline">{t("vault:skills.empty")}</div>
            ) : (
              filteredSkills.map((sk) => (
                <div key={sk.id} className="item-card" style={{ opacity: sk.enabled ? 1 : 0.55 }}>
                  <div className="item-card-head">
                    <span className="item-card-title">🧩 {sk.name}</span>
                    <span className={`badge ${sk.enabled ? "ok" : ""}`}>
                      {sk.enabled ? t("vault:memories.enable") : t("vault:memories.disable")}
                    </span>
                  </div>
                  {sk.description && (
                    <div style={{ fontSize: 12, color: "var(--text-muted)" }}>{sk.description}</div>
                  )}
                  <div className="item-card-body">{sk.instructions}</div>
                  <div className="item-card-actions">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => void ipc.updateSkill(sk.id, { enabled: !sk.enabled })}
                    >
                      {sk.enabled ? t("vault:memories.disable") : t("vault:memories.enable")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => openModal({ type: "skill", existing: sk })}
                    >
                      {t("common:actions.edit")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger-ghost"
                      onClick={() =>
                        openModal({
                          type: "confirm",
                          title: t("common:actions.delete"),
                          message: t("vault:skills.deleteConfirm", { name: sk.name }),
                          danger: true,
                          confirmLabel: t("common:actions.delete"),
                          onConfirm: async () => {
                            await ipc.deleteSkill(sk.id);
                            toast(t("vault:skills.deleted"));
                          },
                        })
                      }
                    >
                      {t("common:actions.delete")}
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
