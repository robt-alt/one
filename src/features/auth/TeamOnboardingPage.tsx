import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import oneLogoUrl from "@/assets/one-logo.png";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";

interface TeamOnboardingPageProps {
  onDone: () => void;
}

/**
 * Post-login 1-step minimalist team setup screen shown only when a newly signed-in user
 * does not belong to any team yet. Matches the exact frameless minimalism of `CloudLoginPage`
 * and always allows skipping straight into the workspace.
 */
export const TeamOnboardingPage: React.FC<TeamOnboardingPageProps> = ({ onDone }) => {
  const { t } = useTranslation(["common", "contacts"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const setCloudAuth = useAppStore((s) => s.setCloudAuth);
  const updateUserProfile = useAppStore((s) => s.updateUserProfile);
  const refreshCloudTeams = useAppStore((s) => s.refreshCloudTeams);
  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const toast = useAppStore((s) => s.toast);

  const initialNick = cloudAuth.user?.display_name?.trim() || "";
  const [mode, setMode] = useState<"create" | "join">("create");
  const [displayName, setDisplayName] = useState(initialNick);
  const [teamName, setTeamName] = useState("");
  const [inviteCode, setInviteCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState("");

  useEscapeKey(!busy, onDone);

  const isSubmitReady =
    mode === "create" ? teamName.trim().length > 0 : inviteCode.trim().length > 0;

  const syncNicknameIfChanged = async () => {
    const cleanNick = displayName.trim();
    if (!cleanNick || cleanNick === initialNick) return;
    const nextAuth = await ipc.updateCloudProfile({ display_name: cleanNick });
    setCloudAuth(nextAuth);
    updateUserProfile({ defaultNickname: cleanNick });
    await ipc.updateSettings({ default_user_nickname: cleanNick }).catch(() => {});
  };

  const handleSubmit = async () => {
    setErrorMsg("");
    if (mode === "create" && !teamName.trim()) {
      setErrorMsg(t("contacts:team.humanTeamNameRequired"));
      return;
    }
    if (mode === "join" && !inviteCode.trim()) {
      setErrorMsg(t("contacts:team.joinCodeRequired"));
      return;
    }

    setBusy(true);
    try {
      await syncNicknameIfChanged();
      if (mode === "create") {
        const created = await ipc.cloudCreateTeam({ name: teamName.trim() });
        await refreshCloudTeams();
        setActiveHumanTeamId(created.id);
        toast(t("contacts:team.humanTeamSavedToast", { name: created.name }));
      } else {
        const joined = await ipc.cloudJoinTeam({
          code: inviteCode.trim().toUpperCase(),
        });
        await refreshCloudTeams();
        setActiveHumanTeamId(joined.id);
        toast(t("contacts:team.humanTeamJoinedToast", { name: joined.name }));
      }
      onDone();
    } catch (e) {
      setErrorMsg((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="cauth-min-page one-view-enter"
      role="main"
      aria-label={t("common:cloudAuth.onboardingTitle")}
    >
      <header className="cauth-page-dragbar" data-tauri-drag-region />

      <div className="cauth-min-center">
        <div className="cauth-min-col">
          <div className="cauth-min-brand" aria-hidden="true">
            <img src={oneLogoUrl} alt="" className="cauth-orb-img" draggable={false} />
          </div>

          <div className="cauth-min-step">
            <h1 className="cauth-min-title">{t("common:cloudAuth.onboardingTitle")}</h1>
            <p className="cauth-min-sub">{t("common:cloudAuth.onboardingSubtitle")}</p>

            <div className="cauth-onb-tabs" role="tablist">
              <button
                type="button"
                role="tab"
                aria-selected={mode === "create"}
                className={`cauth-onb-tab ${mode === "create" ? "is-active" : ""}`}
                disabled={busy}
                onClick={() => {
                  setMode("create");
                  setErrorMsg("");
                }}
              >
                {t("contacts:team.tabCreateTeam")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === "join"}
                className={`cauth-onb-tab ${mode === "join" ? "is-active" : ""}`}
                disabled={busy}
                onClick={() => {
                  setMode("join");
                  setErrorMsg("");
                }}
              >
                {t("contacts:team.tabJoinTeam")}
              </button>
            </div>

            <div className="cauth-min-form">
              <label className="cauth-min-label" htmlFor="cauth-onb-nick">
                {t("common:cloudAuth.onboardingNickLabel")}
              </label>
              <input
                id="cauth-onb-nick"
                type="text"
                className="cauth-min-input"
                value={displayName}
                placeholder={t("common:cloudAuth.onboardingNickPlaceholder")}
                disabled={busy}
                onChange={(e) => setDisplayName(e.target.value)}
              />

              {mode === "create" ? (
                <>
                  <label className="cauth-min-label" htmlFor="cauth-onb-team">
                    {t("contacts:team.humanTeamNameLabel")}
                  </label>
                  <input
                    id="cauth-onb-team"
                    type="text"
                    autoFocus
                    className={`cauth-min-input ${errorMsg ? "is-error" : ""}`}
                    value={teamName}
                    placeholder={t("contacts:team.humanTeamNamePlaceholder")}
                    disabled={busy}
                    onChange={(e) => {
                      setTeamName(e.target.value);
                      if (errorMsg) setErrorMsg("");
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !busy) {
                        e.preventDefault();
                        void handleSubmit();
                      }
                    }}
                  />
                </>
              ) : (
                <>
                  <label className="cauth-min-label" htmlFor="cauth-onb-code">
                    {t("contacts:team.joinCodeLabel")}
                  </label>
                  <input
                    id="cauth-onb-code"
                    type="text"
                    autoFocus
                    className={`cauth-min-input ${errorMsg ? "is-error" : ""}`}
                    value={inviteCode}
                    placeholder={t("contacts:team.joinCodePlaceholder")}
                    disabled={busy}
                    onChange={(e) => {
                      setInviteCode(e.target.value);
                      if (errorMsg) setErrorMsg("");
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !busy) {
                        e.preventDefault();
                        void handleSubmit();
                      }
                    }}
                  />
                </>
              )}

              {errorMsg && (
                <div className="cauth-min-err" role="alert">
                  <span>{errorMsg}</span>
                </div>
              )}

              <button
                type="button"
                className={`cauth-min-primary ${isSubmitReady ? "is-ready" : ""}`}
                disabled={busy || !isSubmitReady}
                onClick={() => void handleSubmit()}
              >
                {busy ? (
                  <>
                    <span className="cauth-spinner" aria-hidden="true" />
                    <span>{t("common:cloudAuth.onboardingSubmitting")}</span>
                  </>
                ) : (
                  <span>
                    {mode === "create"
                      ? t("common:cloudAuth.onboardingCreateCta")
                      : t("common:cloudAuth.onboardingJoinCta")}
                  </span>
                )}
              </button>

              <button
                type="button"
                className="cauth-onb-skip-btn"
                disabled={busy}
                onClick={() => {
                  void syncNicknameIfChanged().catch(() => {});
                  onDone();
                }}
              >
                {t("common:cloudAuth.onboardingSkipBtn")}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
