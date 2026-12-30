import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";

interface LocalModeTeamGateProps {
  variant: "humanTeams" | "memberAgents";
}

/**
 * Calm Style A gate screen displayed in Team Interconnection views (`我的团队` / `成员智能体`)
 * while One is running in Local-Only Mode (signed out).
 */
export const LocalModeTeamGate: React.FC<LocalModeTeamGateProps> = ({ variant }) => {
  const { t } = useTranslation("common");
  const openCloudLogin = useAppStore((s) => s.openCloudLogin);

  const isTeams = variant === "humanTeams";

  return (
    <div className="cauth-gate-shell one-view-enter">
      <div className="cauth-gate-card">
        <span className="cauth-mode-pill">{t("cloudAuth.localModeBadge")}</span>
        <h2 className="cauth-gate-title">
          {isTeams ? t("cloudAuth.gateTeamsTitle") : t("cloudAuth.gateMemberAgentsTitle")}
        </h2>
        <p className="cauth-gate-desc">
          {isTeams ? t("cloudAuth.gateTeamsDesc") : t("cloudAuth.gateMemberAgentsDesc")}
        </p>

        <ul className="cauth-gate-points">
          <li>{t("cloudAuth.gatePointLocalSafe")}</li>
          <li>{t("cloudAuth.gatePointTeamSync")}</li>
          <li>{t("cloudAuth.gatePointBorrowReady")}</li>
        </ul>

        <div className="cauth-gate-actions">
          <button
            type="button"
            className="btn btn-primary"
            onClick={() =>
              openCloudLogin({
                reason: isTeams
                  ? t("cloudAuth.gateTeamsReason")
                  : t("cloudAuth.gateMemberAgentsReason"),
              })
            }
          >
            {t("cloudAuth.signInToEnableBtn")}
          </button>
        </div>

        <p className="cauth-gate-foot">{t("cloudAuth.privacyNote")}</p>
      </div>
    </div>
  );
};
