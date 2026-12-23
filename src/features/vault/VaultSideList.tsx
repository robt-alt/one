import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";

export const VaultSideList: React.FC = () => {
  const { t } = useTranslation("vault");
  const vaultSubTab = useAppStore((s) => s.vaultSubTab);
  const setVaultSubTab = useAppStore((s) => s.setVaultSubTab);
  const memoriesCount = useAppStore((s) => s.memories.length);
  const skillsCount = useAppStore((s) => s.skills.length);

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 4, paddingTop: 4 }}>
      <div
        className={`list-item ${vaultSubTab === "memories" ? "active" : ""}`}
        onClick={() => setVaultSubTab("memories")}
      >
        <div className="avatar" style={{ backgroundColor: "#1456f0" }}>
          💡
        </div>
        <div className="list-item-body">
          <div className="list-item-top">
            <span className="list-item-name">{t("tabs.memories")}</span>
            <span className="badge">{memoriesCount}</span>
          </div>
          <div className="list-item-sub">{t("tabs.memoriesDesc")}</div>
        </div>
      </div>

      <div
        className={`list-item ${vaultSubTab === "skills" ? "active" : ""}`}
        onClick={() => setVaultSubTab("skills")}
      >
        <div className="avatar" style={{ backgroundColor: "#10a37f" }}>
          🧩
        </div>
        <div className="list-item-body">
          <div className="list-item-top">
            <span className="list-item-name">{t("tabs.skills")}</span>
            <span className="badge">{skillsCount}</span>
          </div>
          <div className="list-item-sub">{t("tabs.skillsDesc")}</div>
        </div>
      </div>
    </div>
  );
};
