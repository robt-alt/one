import type React from "react";
import { useTranslation } from "react-i18next";
import { AppLaunchScreen } from "@/app/AppLaunchScreen";
import { ModalRoot } from "@/app/ModalRoot";
import { RemoteConnectScreen } from "@/app/RemoteConnectScreen";
import { DesktopShell } from "@/app/shells/DesktopShell";
import { MobileShell } from "@/app/shells/MobileShell";
import { useAppStore } from "@/app/store";
import { useAppBootstrap } from "@/app/useAppBootstrap";
import { CloudLoginPage } from "@/features/auth/CloudLoginPage";
import { TeamOnboardingPage } from "@/features/auth/TeamOnboardingPage";
import { SpotlightTour } from "@/features/onboarding/SpotlightTour";
import { requiresRemotePairing } from "@/shared/api/runtimeEnv";
import { useViewportMode } from "@/shared/hooks/useViewportMode";
import { ImageLightbox, ToastHost } from "@/shared/ui/Overlays";

/**
 * Thin top-level application host:
 * - Coordinates bootstrap + live transport bridge
 * - Shows `RemoteConnectScreen` when running in Web/Mobile/Remote mode without valid credentials
 * - Mounts dedicated `DesktopShell` (> 768px) or `MobileShell` (<= 768px) cleanly by SRP
 */
export const AppShell: React.FC = () => {
  useAppBootstrap();
  const { t } = useTranslation("common");
  const { isMobile } = useViewportMode();

  const ready = useAppStore((s) => s.ready);
  const bootstrapStage = useAppStore((s) => s.bootstrapStage);
  const bootstrapError = useAppStore((s) => s.bootstrapError);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const settings = useAppStore((s) => s.settings);
  const transportMode = useAppStore((s) => s.transportMode);
  const connectionStatus = useAppStore((s) => s.connectionStatus);
  const remoteSetupOpen = useAppStore((s) => s.remoteSetupOpen);
  const openRemoteSetup = useAppStore((s) => s.openRemoteSetup);
  const closeRemoteSetup = useAppStore((s) => s.closeRemoteSetup);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const cloudLoginOpen = useAppStore((s) => s.cloudLoginOpen);
  const cloudLoginOptions = useAppStore((s) => s.cloudLoginOptions);
  const teamOnboardingOpen = useAppStore((s) => s.teamOnboardingOpen);
  const localModeChosen = useAppStore((s) => s.localModeChosen);
  const closeCloudLogin = useAppStore((s) => s.closeCloudLogin);
  const closeTeamOnboarding = useAppStore((s) => s.closeTeamOnboarding);
  const chooseLocalMode = useAppStore((s) => s.chooseLocalMode);

  const needsRemoteGate =
    transportMode === "remote" &&
    (requiresRemotePairing() || (!ready && connectionStatus === "auth_required"));

  const showRemoteScreen = remoteSetupOpen || needsRemoteGate;

  const showFirstLaunchLogin =
    ready &&
    transportMode !== "remote" &&
    cloudAuth.mode !== "signed_in" &&
    !localModeChosen;

  const showCloudLoginPage = ready && (cloudLoginOpen || showFirstLaunchLogin);
  const showTeamOnboarding =
    ready && !showCloudLoginPage && cloudAuth.mode === "signed_in" && teamOnboardingOpen;
  const mountWorkspaceShell = ready && !showFirstLaunchLogin;

  return (
    <>
      {showRemoteScreen ? (
        <RemoteConnectScreen
          canCancel={ready && !needsRemoteGate}
          onCancel={closeRemoteSetup}
        />
      ) : (
        <>
          {mountWorkspaceShell && (
            <>
              {isMobile ? <MobileShell /> : <DesktopShell />}
              {!isMobile &&
                !showCloudLoginPage &&
                !showTeamOnboarding &&
                !settings.admin_onboarding_completed && <SpotlightTour />}
              <ModalRoot />
              <ImageLightbox />
            </>
          )}
          {showCloudLoginPage && (
            <CloudLoginPage
              allowEscapeClose={mountWorkspaceShell}
              initialServerUrl={cloudLoginOptions?.initialServerUrl}
              reason={cloudLoginOptions?.reason}
              onUseLocalMode={chooseLocalMode}
              onSignedIn={closeCloudLogin}
            />
          )}
          {showTeamOnboarding && <TeamOnboardingPage onDone={closeTeamOnboarding} />}
          <AppLaunchScreen
            ready={ready}
            stage={bootstrapStage}
            error={bootstrapError}
            onRetry={() => void bootstrap()}
            secondaryActionLabel={
              transportMode === "remote" ? t("remote.configureShortBtn") : undefined
            }
            onSecondaryAction={transportMode === "remote" ? openRemoteSetup : undefined}
          />
        </>
      )}
      <ToastHost />
    </>
  );
};
