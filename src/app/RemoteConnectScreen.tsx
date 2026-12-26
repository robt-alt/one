import { useCallback, useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import oneLogoUrl from "@/assets/one-logo.png";
import { useAppStore } from "@/app/store";
import { attachEventBridge } from "@/shared/api/eventBridge";
import { remoteApi } from "@/shared/api/ipcClient";
import {
  clearConsumedPairingHint,
  consumeUrlPairingHint,
  detectDefaultDeviceName,
  getDefaultRemoteServerUrl,
  isTauriRuntime,
  loadRemoteConfig,
  normalizeServerUrl,
  saveRemoteConfig,
  setConnectionStatus,
} from "@/shared/api/runtimeEnv";
import { useImeInput } from "@/shared/hooks/useImeInput";
import { useViewportMode } from "@/shared/hooks/useViewportMode";
import type { RemoteHealthInfo } from "@/shared/types/domain";
import { CheckIcon, LinkIcon, QrCodeIcon, ShieldCheckIcon } from "@/shared/ui/Icons";

interface RemoteConnectScreenProps {
  /** Allow dismissing back to the active workspace when opened as a reconfiguration sheet. */
  canCancel?: boolean;
  onConnected?: () => void;
  onCancel?: () => void;
}

type AuthTab = "pair" | "token";

/**
 * Adaptive remote connection screen:
 * - When opened via a scanned QR link (`#pair=...` or `#token=...`), auto-pairs immediately.
 * - On mobile viewports without a scanned link, leads with a clean QR-scan guide and hides
 *   manual server/credential fields behind a secondary toggle.
 * - On desktop viewports (PC-to-PC), shows the full manual configuration form directly.
 */
export const RemoteConnectScreen: React.FC<RemoteConnectScreenProps> = ({
  canCancel = false,
  onConnected,
  onCancel,
}) => {
  const { t } = useTranslation(["common", "settings"]);
  const { isMobile } = useViewportMode();
  const bootstrap = useAppStore((s) => s.bootstrap);
  const closeRemoteSetup = useAppStore((s) => s.closeRemoteSetup);
  const toast = useAppStore((s) => s.toast);
  const ime = useImeInput();

  const saved = loadRemoteConfig();
  const urlHint = consumeUrlPairingHint();
  const hasScannedSecret = Boolean(urlHint?.pairingCode || urlHint?.token);

  const [manualExpanded, setManualExpanded] = useState(!isMobile);
  const [autoPairing, setAutoPairing] = useState(hasScannedSecret);
  const [authTab, setAuthTab] = useState<AuthTab>(urlHint?.token ? "token" : "pair");
  const [serverUrl, setServerUrl] = useState(
    urlHint?.serverUrl || saved.serverUrl || getDefaultRemoteServerUrl()
  );
  const [pairingCode, setPairingCode] = useState(urlHint?.pairingCode || "");
  const [directToken, setDirectToken] = useState(urlHint?.token || saved.deviceToken || "");
  const [deviceName, setDeviceName] = useState(saved.deviceName || detectDefaultDeviceName());
  const [showSecret, setShowSecret] = useState(false);
  const [testing, setTesting] = useState(false);
  const [connecting, setConnecting] = useState(false);
  const [health, setHealth] = useState<RemoteHealthInfo | null>(null);
  const [errorMsg, setErrorMsg] = useState("");

  const autoStartedRef = useRef(false);

  // Sync default mode when toggling between desktop and mobile viewports (e.g. DevTools resize).
  useEffect(() => {
    setManualExpanded(!isMobile);
  }, [isMobile]);

  useEffect(() => {
    setHealth(null);
    setErrorMsg("");
  }, [serverUrl]);

  const executeConnect = useCallback(
    async (opts: {
      rawUrl: string;
      mode: AuthTab;
      secret: string;
      devName: string;
      preferSavedIfValid?: boolean;
    }) => {
      const cleanUrl = normalizeServerUrl(opts.rawUrl);
      if (!cleanUrl) {
        setErrorMsg(t("common:remote.errNoServer"));
        return false;
      }
      const cleanSecret = opts.secret.trim();
      if (!cleanSecret) {
        setErrorMsg(
          opts.mode === "pair"
            ? t("common:remote.errPairingRequired")
            : t("common:remote.errTokenRequired")
        );
        return false;
      }

      setConnecting(true);
      setErrorMsg("");
      try {
        const existingCfg = loadRemoteConfig();
        let tokenToSave = cleanSecret;
        let deviceId = existingCfg.deviceId;
        const cleanName = opts.devName.trim() || detectDefaultDeviceName();
        let reusedSavedToken = false;

        if (
          opts.mode === "pair" &&
          opts.preferSavedIfValid &&
          existingCfg.deviceToken &&
          normalizeServerUrl(existingCfg.serverUrl) === cleanUrl
        ) {
          // If this device is already paired to the exact same Hub URL, verify its permanent
          // token first so re-scanning an old/expired QR code opens straight into chat cleanly.
          // If the saved device was revoked on the Hub, fall through and redeem the new code.
          try {
            await remoteApi.fetchWsTicket();
            tokenToSave = existingCfg.deviceToken;
            deviceId = existingCfg.deviceId;
            reusedSavedToken = true;
          } catch {
            // Saved token is no longer valid; continue to normal pairing-code exchange.
          }
        }

        if (opts.mode === "pair" && !reusedSavedToken) {
          const paired = await remoteApi.pairDevice(cleanUrl, cleanSecret, cleanName);
          tokenToSave = paired.device_token;
          deviceId = paired.device_id;
        }

        saveRemoteConfig({
          mode: "remote",
          serverUrl: cleanUrl,
          deviceToken: tokenToSave,
          deviceId,
          deviceName: cleanName,
        });
        clearConsumedPairingHint();
        setConnectionStatus("connecting");
        closeRemoteSetup();
        await attachEventBridge();
        await bootstrap();
        if (!reusedSavedToken) {
          toast(t("common:remote.connectedToast"));
        }
        onConnected?.();
        return true;
      } catch (err) {
        setErrorMsg((err as Error).message);
        return false;
      } finally {
        setConnecting(false);
      }
    },
    [bootstrap, closeRemoteSetup, onConnected, t, toast]
  );

  // Auto-complete pairing immediately when launched from a desktop QR code URL.
  useEffect(() => {
    if (!hasScannedSecret || autoStartedRef.current) return;
    autoStartedRef.current = true;
    const mode: AuthTab = urlHint?.token ? "token" : "pair";
    const secret = urlHint?.token || urlHint?.pairingCode || "";
    const targetUrl = urlHint?.serverUrl || saved.serverUrl || getDefaultRemoteServerUrl();

    void executeConnect({
      rawUrl: targetUrl,
      mode,
      secret,
      devName: saved.deviceName || detectDefaultDeviceName(),
      preferSavedIfValid: mode === "pair",
    }).then((ok) => {
      if (!ok) {
        setAutoPairing(false);
        setManualExpanded(true);
      }
    });
  }, [hasScannedSecret, urlHint, saved.serverUrl, saved.deviceName, executeConnect]);

  const handleTest = async () => {
    const cleanUrl = normalizeServerUrl(serverUrl);
    if (!cleanUrl) {
      setErrorMsg(t("common:remote.errNoServer"));
      return;
    }
    setTesting(true);
    setErrorMsg("");
    setHealth(null);
    try {
      const info = await remoteApi.testHealth(cleanUrl);
      setHealth(info);
    } catch (e) {
      setErrorMsg((e as Error).message);
    } finally {
      setTesting(false);
    }
  };

  const handleManualSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    await executeConnect({
      rawUrl: serverUrl,
      mode: authTab,
      secret: authTab === "pair" ? pairingCode : directToken,
      devName: deviceName,
    });
  };

  const handleUseLocalTauri = async () => {
    saveRemoteConfig({ mode: "tauri" });
    setConnectionStatus("connected");
    closeRemoteSetup();
    await attachEventBridge();
    await bootstrap();
    toast(t("common:remote.switchedLocalToast"));
    onConnected?.();
  };

  const showMobileScanGuide = isMobile && !manualExpanded && !autoPairing;

  return (
    <div className={`remote-connect-page ${showMobileScanGuide ? "is-mobile-full" : ""}`}>
      <div className={`remote-connect-card ${showMobileScanGuide ? "is-scan-minimal" : ""}`}>
        {!showMobileScanGuide && (
          <div className="remote-connect-brand">
            <img
              src={oneLogoUrl}
              alt="One"
              className="remote-connect-logo"
              draggable={false}
            />
            <div>
              <h1 className="remote-connect-title">{t("common:remote.connectTitle")}</h1>
              <p className="remote-connect-subtitle">{t("common:remote.connectSubtitle")}</p>
            </div>
          </div>
        )}

        {autoPairing ? (
          <div className="remote-auto-pair-box" role="status" aria-live="polite">
            <div className="remote-auto-pair-spinner" aria-hidden="true" />
            <div className="remote-auto-pair-title">{t("common:remote.autoPairingTitle")}</div>
            <div className="remote-auto-pair-host">{normalizeServerUrl(serverUrl)}</div>
          </div>
        ) : showMobileScanGuide ? (
          <div className="remote-scan-minimal">
            <div className="remote-scan-top">
              <img
                src={oneLogoUrl}
                alt="One"
                className="remote-scan-brand-logo"
                draggable={false}
              />
              <h1 className="remote-scan-heading">{t("common:remote.scanGuideTitle")}</h1>
              <p className="remote-scan-sub">{t("common:remote.scanGuideSubtitle")}</p>
            </div>

            <div className="remote-scan-middle">
              <div className="remote-scan-hero">
                <div className="remote-scan-icon-ring">
                  <QrCodeIcon size={40} />
                </div>
                <div className="remote-scan-hero-caption">
                  {t("common:remote.scanCameraHint")}
                </div>
                <div className="remote-scan-path-pill">
                  {t("common:remote.scanPathHint")}
                </div>
              </div>

              <div className="remote-scan-highlights">
                <span className="remote-highlight-chip">{t("common:remote.chipLocalExec")}</span>
                <span className="remote-highlight-chip">{t("common:remote.chipAutoReconnect")}</span>
                <span className="remote-highlight-chip">{t("common:remote.chipDataLocal")}</span>
              </div>
            </div>

            <div className="remote-scan-footer">
              <button
                type="button"
                className="btn remote-scan-manual-btn"
                onClick={() => setManualExpanded(true)}
              >
                <LinkIcon size={14} />
                <span>{t("common:remote.switchToManualBtn")}</span>
              </button>
              {canCancel && onCancel && (
                <button type="button" className="btn-link" onClick={onCancel}>
                  {t("common:actions.cancel")}
                </button>
              )}
              <div className="remote-scan-foot-note">
                <ShieldCheckIcon size={13} />
                <span>{t("common:remote.securityNote")}</span>
              </div>
            </div>
          </div>
        ) : (
          <form className="remote-connect-form" onSubmit={(e) => void handleManualSubmit(e)}>
            <div className="field">
              <label className="field-label-text" htmlFor="one-remote-url">
                {t("common:remote.serverUrlLabel")}
              </label>
              <div className="remote-url-row">
                <input
                  id="one-remote-url"
                  type="text"
                  inputMode="url"
                  autoCapitalize="none"
                  autoCorrect="off"
                  spellCheck={false}
                  value={serverUrl}
                  placeholder={t("common:remote.serverUrlPlaceholder")}
                  onChange={(e) => setServerUrl(e.target.value)}
                  onCompositionStart={ime.onCompositionStart}
                  onCompositionEnd={ime.onCompositionEnd}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={testing || connecting || !serverUrl.trim()}
                  onClick={() => void handleTest()}
                >
                  {testing ? t("common:remote.testingBtn") : t("common:remote.testBtn")}
                </button>
              </div>
              <div className="remote-field-hint">{t("common:remote.serverUrlHint")}</div>
              {health && (
                <div className="remote-health-pill is-ok">
                  <CheckIcon size={12} />
                  <span>
                    {t("common:remote.healthOk", {
                      latency: health.latency_ms,
                      node: health.node_name || health.version || "one-daemon",
                    })}
                  </span>
                </div>
              )}
            </div>

            <div className="remote-auth-tabs" role="tablist">
              <button
                type="button"
                role="tab"
                aria-selected={authTab === "pair"}
                className={`remote-auth-tab ${authTab === "pair" ? "is-active" : ""}`}
                onClick={() => {
                  setAuthTab("pair");
                  setErrorMsg("");
                }}
              >
                {t("common:remote.tabPairingCode")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={authTab === "token"}
                className={`remote-auth-tab ${authTab === "token" ? "is-active" : ""}`}
                onClick={() => {
                  setAuthTab("token");
                  setErrorMsg("");
                }}
              >
                {t("common:remote.tabDirectToken")}
              </button>
            </div>

            {authTab === "pair" ? (
              <div className="field">
                <label className="field-label-text" htmlFor="one-pairing-code">
                  {t("common:remote.pairingCodeLabel")}
                </label>
                <div className="remote-secret-row">
                  <input
                    id="one-pairing-code"
                    type={showSecret ? "text" : "password"}
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    value={pairingCode}
                    placeholder={t("common:remote.pairingCodePlaceholder")}
                    onChange={(e) => setPairingCode(e.target.value)}
                    onCompositionStart={ime.onCompositionStart}
                    onCompositionEnd={ime.onCompositionEnd}
                  />
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => setShowSecret((v) => !v)}
                  >
                    {showSecret
                      ? t("settings:providerSetup.hideSecret")
                      : t("settings:providerSetup.showSecret")}
                  </button>
                </div>
                <div className="remote-field-hint">{t("common:remote.pairingCodeHint")}</div>
              </div>
            ) : (
              <div className="field">
                <label className="field-label-text" htmlFor="one-device-token">
                  {t("common:remote.directTokenLabel")}
                </label>
                <div className="remote-secret-row">
                  <input
                    id="one-device-token"
                    type={showSecret ? "text" : "password"}
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    value={directToken}
                    placeholder={t("common:remote.directTokenPlaceholder")}
                    onChange={(e) => setDirectToken(e.target.value)}
                    onCompositionStart={ime.onCompositionStart}
                    onCompositionEnd={ime.onCompositionEnd}
                  />
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => setShowSecret((v) => !v)}
                  >
                    {showSecret
                      ? t("settings:providerSetup.hideSecret")
                      : t("settings:providerSetup.showSecret")}
                  </button>
                </div>
                <div className="remote-field-hint">{t("common:remote.directTokenHint")}</div>
              </div>
            )}

            <div className="field">
              <label className="field-label-text" htmlFor="one-device-name">
                {t("common:remote.deviceNameLabel")}
              </label>
              <input
                id="one-device-name"
                type="text"
                value={deviceName}
                placeholder={t("common:remote.deviceNamePlaceholder")}
                onChange={(e) => setDeviceName(e.target.value)}
                onCompositionStart={ime.onCompositionStart}
                onCompositionEnd={ime.onCompositionEnd}
              />
            </div>

            {errorMsg && (
              <div className="remote-error-box" role="alert">
                {errorMsg}
              </div>
            )}

            <div className="remote-security-note">
              <ShieldCheckIcon size={15} />
              <span>{t("common:remote.securityNote")}</span>
            </div>

            <div className="remote-connect-actions">
              {isMobile && (
                <button
                  type="button"
                  className="btn"
                  disabled={connecting}
                  onClick={() => {
                    setErrorMsg("");
                    setManualExpanded(false);
                  }}
                >
                  <QrCodeIcon size={14} />
                  <span>{t("common:remote.backToScanBtn")}</span>
                </button>
              )}
              {canCancel && onCancel && (
                <button
                  type="button"
                  className="btn"
                  disabled={connecting}
                  onClick={onCancel}
                >
                  {t("common:actions.cancel")}
                </button>
              )}
              {isTauriRuntime() && (
                <button
                  type="button"
                  className="btn"
                  disabled={connecting}
                  onClick={() => void handleUseLocalTauri()}
                >
                  {t("common:remote.useLocalCoreBtn")}
                </button>
              )}
              <button
                type="submit"
                className="btn btn-primary remote-connect-submit"
                disabled={connecting}
              >
                <LinkIcon size={14} />
                <span>
                  {connecting ? t("common:remote.connectingBtn") : t("common:remote.connectBtn")}
                </span>
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
};
