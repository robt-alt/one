import { useCallback, useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { attachEventBridge } from "@/shared/api/eventBridge";
import { remoteApi } from "@/shared/api/ipcClient";
import {
  clearRemoteCredentials,
  isTauriRuntime,
  saveRemoteConfig,
  setConnectionStatus,
} from "@/shared/api/runtimeEnv";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { RemoteGatewayStatus, RemotePairingOffer } from "@/shared/types/domain";
import { JoinClusterModal } from "@/features/settings/JoinClusterModal";
import { SettingsSubpageShell } from "@/features/settings/SettingsSubpageShell";
import { CollapsibleCard } from "@/shared/ui/CollapsibleCard";
import {
  CheckIcon,
  ChevronRightIcon,
  CopyIcon,
  LinkIcon,
  MonitorIcon,
  PlusIcon,
  QrCodeIcon,
  RefreshIcon,
  SmartphoneIcon,
} from "@/shared/ui/Icons";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { formatTimestamp } from "@/shared/utils/formatters";

interface RemoteConnectionCardProps {
  collapsed?: boolean;
  onToggle?: () => void;
  onBack?: () => void;
}

/**
 * Seamless `t3code`-style Remote Connection Settings Card:
 * 1. One-click "Enable Remote Access": auto-starts managed `cloudflared` (auto-installing if absent),
 *    detects the live public URL, and automatically renders a scannable QR code with zero terminal setup.
 * 2. Optional collapsible "Fixed Domain" drawer for persistent Cloudflare Named Tunnel tokens.
 * 3. Paired devices list (revoke anytime) & PC-to-PC remote hub switching.
 */
export const RemoteConnectionCard: React.FC<RemoteConnectionCardProps> = ({
  collapsed = false,
  onToggle,
  onBack,
}) => {
  const { t } = useTranslation(["settings", "common"]);
  const transportMode = useAppStore((s) => s.transportMode);
  const connectionStatus = useAppStore((s) => s.connectionStatus);
  const remoteServerUrl = useAppStore((s) => s.remoteServerUrl);
  const tunnelStatus = useAppStore((s) => s.remoteTunnelStatus);
  const setRemoteTunnelStatus = useAppStore((s) => s.setRemoteTunnelStatus);
  const remoteNodes = useAppStore((s) => s.remoteNodes);
  const setRemoteNodes = useAppStore((s) => s.setRemoteNodes);
  const remoteEdgeStatus = useAppStore((s) => s.remoteEdgeStatus);
  const setRemoteEdgeStatus = useAppStore((s) => s.setRemoteEdgeStatus);
  const openRemoteSetup = useAppStore((s) => s.openRemoteSetup);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const toast = useAppStore((s) => s.toast);
  const ime = useImeInput();

  const [testing, setTesting] = useState(false);
  const [tunnelBusy, setTunnelBusy] = useState(false);
  const [generatingQr, setGeneratingQr] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [removingNodeId, setRemovingNodeId] = useState<string | null>(null);
  const [generatingJoinCmd, setGeneratingJoinCmd] = useState(false);
  const [pendingInviteAfterTunnel, setPendingInviteAfterTunnel] = useState(false);
  const [nodeInvite, setNodeInvite] = useState<{ invite: string; cliCmd: string } | null>(null);
  const [inviteCopied, setInviteCopied] = useState(false);
  const [cliAdvancedOpen, setCliAdvancedOpen] = useState(false);
  const [joinModalOpen, setJoinModalOpen] = useState(false);
  const [leavingCluster, setLeavingCluster] = useState(false);
  const [gatewayStatus, setGatewayStatus] = useState<RemoteGatewayStatus | null>(null);
  const [pairingOffer, setPairingOffer] = useState<RemotePairingOffer | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [fixedUrl, setFixedUrl] = useState("");
  const [fixedToken, setFixedToken] = useState("");
  const [fixedAutoStart, setFixedAutoStart] = useState(true);
  const [savingFixed, setSavingFixed] = useState(false);

  const lastAutoQrUrlRef = useRef<string>("");
  const isRemote = transportMode === "remote";

  const refreshGateway = useCallback(async () => {
    const st = await remoteApi.getGatewayStatus();
    if (st) {
      setGatewayStatus(st);
      if (st.tunnel) {
        setRemoteTunnelStatus(st.tunnel);
        setFixedUrl((prev) => (prev ? prev : st.tunnel?.fixed_public_url || ""));
        setFixedAutoStart(st.tunnel.auto_start || Boolean(st.tunnel.has_named_token));
      }
      if (st.nodes) {
        setRemoteNodes(st.nodes);
      }
      if (st.edge_worker) {
        setRemoteEdgeStatus(st.edge_worker);
      }
    }
  }, [setRemoteTunnelStatus, setRemoteNodes, setRemoteEdgeStatus]);

  useEffect(() => {
    if (!collapsed) {
      void refreshGateway();
    }
  }, [collapsed, refreshGateway]);

  // Lightweight fallback poll while tunnel is transitioning (`installing` / `starting`)
  // in case an event arrived before the panel mounted.
  useEffect(() => {
    if (
      collapsed ||
      !tunnelStatus ||
      (tunnelStatus.state !== "installing" && tunnelStatus.state !== "starting")
    ) {
      return;
    }
    const timer = window.setInterval(() => {
      void remoteApi.getTunnelStatus().then((next) => {
        if (next) setRemoteTunnelStatus(next);
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [collapsed, tunnelStatus, setRemoteTunnelStatus]);

  const handleGenerateQr = useCallback(
    async (explicitUrl?: string) => {
      setGeneratingQr(true);
      try {
        const offer = await remoteApi.createPairingOffer(explicitUrl || undefined);
        setPairingOffer(offer);
      } catch (e) {
        toast((e as Error).message);
      } finally {
        setGeneratingQr(false);
      }
    },
    [toast]
  );

  // Seamless zero-click QR generation: the instant the managed tunnel comes online,
  // mint a scannable pairing QR code for the live public URL automatically.
  useEffect(() => {
    if (collapsed) return;
    if (tunnelStatus?.state === "running" && tunnelStatus.public_url) {
      if (lastAutoQrUrlRef.current !== tunnelStatus.public_url) {
        lastAutoQrUrlRef.current = tunnelStatus.public_url;
        void handleGenerateQr(tunnelStatus.public_url);
      }
    } else if (tunnelStatus?.state === "stopped") {
      lastAutoQrUrlRef.current = "";
    }
  }, [collapsed, tunnelStatus?.state, tunnelStatus?.public_url, handleGenerateQr]);

  const handleStartTunnel = async (mode?: "quick" | "named") => {
    setTunnelBusy(true);
    setPairingOffer(null);
    lastAutoQrUrlRef.current = "";
    try {
      const st = await remoteApi.startTunnel(mode);
      setRemoteTunnelStatus(st);
      toast(t("settings:remote.tunnelStartedToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTunnelBusy(false);
    }
  };

  const handleStopTunnel = async () => {
    setTunnelBusy(true);
    try {
      const st = await remoteApi.stopTunnel();
      setRemoteTunnelStatus(st);
      setPairingOffer(null);
      lastAutoQrUrlRef.current = "";
      toast(t("settings:remote.tunnelStoppedToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTunnelBusy(false);
    }
  };

  const handleSaveFixedTunnel = async (e: React.FormEvent) => {
    e.preventDefault();
    setSavingFixed(true);
    try {
      const st = await remoteApi.saveNamedTunnelConfig({
        tunnel_token: fixedToken.trim() || undefined,
        fixed_public_url: fixedUrl.trim(),
        auto_start: fixedAutoStart,
      });
      setRemoteTunnelStatus(st);
      setFixedToken("");
      toast(t("settings:remote.fixedSavedToast"));
      if (st.has_named_token && st.fixed_public_url) {
        await handleStartTunnel("named");
      }
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSavingFixed(false);
    }
  };

  const handleClearFixedTunnel = async () => {
    setSavingFixed(true);
    try {
      const st = await remoteApi.saveNamedTunnelConfig({
        clear_token: true,
        fixed_public_url: "",
        auto_start: false,
      });
      setRemoteTunnelStatus(st);
      setFixedUrl("");
      setFixedToken("");
      setFixedAutoStart(false);
      toast(t("settings:remote.fixedSavedToast"));
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSavingFixed(false);
    }
  };

  const handleTest = async () => {
    if (!remoteServerUrl) return;
    setTesting(true);
    try {
      const info = await remoteApi.testHealth(remoteServerUrl);
      toast(
        t("common:remote.healthOk", {
          latency: info.latency_ms,
          node: info.node_name || info.version || "one-daemon",
        })
      );
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTesting(false);
    }
  };

  const handleRevokeDevice = async (deviceId: string) => {
    setRevokingId(deviceId);
    try {
      await remoteApi.revokeDevice(deviceId);
      toast(t("settings:remote.revokedDeviceToast"));
      await refreshGateway();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setRevokingId(null);
    }
  };

  const handleRemoveNode = async (nodeId: string) => {
    setRemovingNodeId(nodeId);
    try {
      await remoteApi.removeNode(nodeId);
      toast(t("settings:remote.nodeRemovedToast"));
      await refreshGateway();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setRemovingNodeId(null);
    }
  };

  const mintInviteForUrl = useCallback(
    async (baseUrl: string) => {
      setGeneratingJoinCmd(true);
      try {
        const offer = await remoteApi.createPairingOffer(baseUrl);
        const invite = `one://join?hub=${encodeURIComponent(baseUrl)}&code=${encodeURIComponent(offer.pairing_code)}`;
        setNodeInvite({
          invite,
          cliCmd: `one-daemon --join ${baseUrl} --code ${offer.pairing_code}`,
        });
        setInviteCopied(false);
      } catch (e) {
        toast((e as Error).message);
      } finally {
        setGeneratingJoinCmd(false);
      }
    },
    [toast]
  );

  // Auto-generate the beginner invite code the moment an auto-started tunnel comes online.
  useEffect(() => {
    if (!pendingInviteAfterTunnel) return;
    if (tunnelStatus?.state === "running" && tunnelStatus.public_url) {
      setPendingInviteAfterTunnel(false);
      void mintInviteForUrl(tunnelStatus.public_url);
    } else if (!tunnelBusy && (tunnelStatus?.state === "error" || tunnelStatus?.state === "stopped")) {
      setPendingInviteAfterTunnel(false);
    }
  }, [
    pendingInviteAfterTunnel,
    tunnelStatus?.state,
    tunnelStatus?.public_url,
    tunnelBusy,
    mintInviteForUrl,
  ]);

  const handleAddComputer = async () => {
    if (tunnelStatus?.state === "running" && tunnelStatus.public_url) {
      await mintInviteForUrl(tunnelStatus.public_url);
      return;
    }
    if (
      isRemote &&
      remoteServerUrl &&
      !/^https?:\/\/(127\.0\.0\.1|localhost)(:|\/|$)/i.test(remoteServerUrl)
    ) {
      await mintInviteForUrl(remoteServerUrl);
      return;
    }
    // On desktop Hub, automatically start the managed tunnel so beginners never receive `127.0.0.1`.
    if (!isRemote) {
      setPendingInviteAfterTunnel(true);
      if (tunnelStatus?.state !== "installing" && tunnelStatus?.state !== "starting") {
        await handleStartTunnel();
      }
      return;
    }
    await mintInviteForUrl(remoteServerUrl || gatewayStatus?.local_url || "http://127.0.0.1:18765");
  };

  const handleLeaveCluster = async () => {
    setLeavingCluster(true);
    try {
      const next = await remoteApi.leaveHubCluster();
      setRemoteEdgeStatus(next);
      toast(t("settings:remote.edgeLeftToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setLeavingCluster(false);
    }
  };

  const handleCopyInvite = async () => {
    if (!nodeInvite) return;
    const ok = await copyTextToClipboard(nodeInvite.invite);
    if (ok) {
      setInviteCopied(true);
      toast(t("settings:remote.copiedInviteToast"));
      window.setTimeout(() => setInviteCopied(false), 2400);
    }
  };

  const handleCopyText = async (value: string, successText: string) => {
    const ok = await copyTextToClipboard(value);
    if (ok) toast(successText);
  };

  const handleDisconnect = async () => {
    clearRemoteCredentials();
    setPairingOffer(null);
    if (isTauriRuntime()) {
      saveRemoteConfig({ mode: "tauri" });
      setConnectionStatus("connected");
      await attachEventBridge();
      await bootstrap();
      toast(t("common:remote.switchedLocalToast"));
    } else {
      setConnectionStatus("auth_required");
      openRemoteSetup();
      toast(t("settings:remote.disconnectedToast"));
    }
  };

  const tState = tunnelStatus?.state || "stopped";
  const isTunnelRunning = tState === "running";
  const isTunnelTransitioning = tState === "installing" || tState === "starting";

  const statusBadgeClass = isRemote
    ? connectionStatus === "connected"
      ? "ok"
      : connectionStatus === "auth_required" || connectionStatus === "offline"
        ? "err"
        : "warn"
    : isTunnelRunning
      ? "ok"
      : isTunnelTransitioning
        ? "warn"
        : "";

  const statusLabel = isRemote
    ? t(`common:remote.status.${connectionStatus}` as never, {
        defaultValue: connectionStatus,
      })
    : isTunnelRunning
      ? t("settings:remote.tunnelStateRunning")
      : isTunnelTransitioning
        ? t(
            tState === "installing"
              ? "settings:remote.tunnelStateInstalling"
              : "settings:remote.tunnelStateStarting"
          )
        : t("settings:remote.localModeBadge");

  const tunnelPillClass =
    tState === "running"
      ? "ok"
      : tState === "error"
        ? "err"
        : isTunnelTransitioning
          ? "warn"
          : "";

  const tunnelPillLabel =
    tState === "running"
      ? t("settings:remote.tunnelStateRunning")
      : tState === "installing"
        ? t("settings:remote.tunnelStateInstalling")
        : tState === "starting"
          ? t("settings:remote.tunnelStateStarting")
          : tState === "error"
            ? t("settings:remote.tunnelStateError")
            : t("settings:remote.tunnelStateStopped");

  const pairedDevices = gatewayStatus?.paired_devices || [];
  const clusterNodes = remoteNodes.length > 0 ? remoteNodes : gatewayStatus?.nodes || [];
  const onlineNodeCount = clusterNodes.filter((n) => n.online).length;
  const edgeStatus = remoteEdgeStatus || gatewayStatus?.edge_worker || null;
  const isJoinedToHub = Boolean(edgeStatus && edgeStatus.state !== "disconnected");
  const defaultLocalNodeName = gatewayStatus?.node_name || edgeStatus?.node_name || "";

  const statusDotClass = isRemote
    ? connectionStatus === "connected"
      ? "is-ok"
      : connectionStatus === "auth_required" || connectionStatus === "offline"
        ? "is-err"
        : "is-warn"
    : isTunnelRunning
      ? "is-ok"
      : isTunnelTransitioning
        ? "is-warn"
        : "is-ok";

  const summaryNodes = (
    <>
      <span className={`badge ${statusBadgeClass}`}>{statusLabel}</span>
      {clusterNodes.length > 0 && (
        <span className={`badge ${onlineNodeCount > 0 ? "ok" : ""}`}>
          {t("settings:remote.nodesTitle", { count: clusterNodes.length })}
        </span>
      )}
    </>
  );

  const topHeaderActions = (
    <div className="remote-topbar-right">
      <div className="remote-topbar-status">
        <span className={`remote-status-dot ${statusDotClass}`} aria-hidden="true" />
        <span className="remote-topbar-mode">
          {isRemote ? t("settings:remote.modeRemote") : t("settings:remote.localModeBadge")}
        </span>
        {!isRemote && gatewayStatus?.running && (
          <code className="remote-status-mono">{gatewayStatus.local_url}</code>
        )}
        {isRemote && remoteServerUrl && (
          <code className="remote-status-mono">{remoteServerUrl}</code>
        )}
      </div>
      <div className="remote-topbar-btns">
        <button type="button" className="btn btn-sm" onClick={openRemoteSetup}>
          <LinkIcon size={13} />
          <span>
            {isRemote
              ? t("settings:remote.reconfigureBtn")
              : t("settings:remote.connectRemoteBtn")}
          </span>
        </button>
        {isRemote && remoteServerUrl && (
          <button
            type="button"
            className="btn btn-sm"
            disabled={testing}
            onClick={() => void handleTest()}
          >
            {testing ? t("common:remote.testingBtn") : t("common:remote.testBtn")}
          </button>
        )}
        {isRemote && (
          <button
            type="button"
            className="btn btn-sm btn-danger-ghost"
            onClick={() => void handleDisconnect()}
          >
            {isTauriRuntime()
              ? t("common:remote.useLocalCoreBtn")
              : t("settings:remote.disconnectBtn")}
          </button>
        )}
      </div>
    </div>
  );

  const stackedSections = (
    <div className="remote-sections-stack">
      {/* Section 1: Full-Width Mobile Remote Access & QR Code */}
      <section className="detail-card remote-section-card">
        <div className="remote-hero-row">
          <div className="remote-hero-main">
            <div className="remote-panel-title-group">
              <span className="remote-panel-icon is-blue" aria-hidden="true">
                <QrCodeIcon size={18} />
              </span>
              <div className="remote-panel-title-text">
                <div className="remote-panel-title-row is-inline">
                  <h3 className="remote-section-title">{t("settings:remote.mobileQrTitle")}</h3>
                  <span className={`badge ${tunnelPillClass}`}>{tunnelPillLabel}</span>
                </div>
                <div className="remote-section-desc">{t("settings:remote.mobileQrDesc")}</div>
              </div>
            </div>

            {isTunnelTransitioning && (
              <div className="remote-tunnel-status-box is-loading" role="status">
                <span className="remote-tunnel-spinner" aria-hidden="true" />
                <span>
                  {tState === "installing"
                    ? t("settings:remote.tunnelInstallingHint")
                    : t("settings:remote.tunnelStartingHint")}
                </span>
              </div>
            )}

            {tState === "error" && tunnelStatus?.last_error && (
              <div className="remote-error-box" role="alert">
                {tunnelStatus.last_error}
              </div>
            )}

            {isTunnelRunning && tunnelStatus?.public_url && (
              <div className="remote-tunnel-url-row">
                <div className="remote-tunnel-url-inline">
                  <span className="remote-tunnel-url-label">
                    <span className="remote-status-dot is-ok" aria-hidden="true" />
                    <span>{t("settings:remote.tunnelLiveUrlLabel")}</span>
                  </span>
                  <code className="remote-tunnel-live-url">{tunnelStatus.public_url}</code>
                </div>
                <button
                  type="button"
                  className="icon-only-btn"
                  title={t("common:actions.copy")}
                  aria-label={t("common:actions.copy")}
                  onClick={() =>
                    void handleCopyText(
                      tunnelStatus.public_url,
                      t("settings:remote.copiedPairLinkToast")
                    )
                  }
                >
                  <CopyIcon size={13} />
                </button>
              </div>
            )}

            {pairingOffer && (
              <div className="remote-pair-meta-strip">
                {isTunnelRunning && (
                  <div className="remote-qr-ready-hint">{t("settings:remote.tunnelReadyHint")}</div>
                )}
                <div className="remote-qr-code-line">
                  <span className="remote-qr-code-pill">{pairingOffer.pairing_code}</span>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() =>
                      void handleCopyText(
                        pairingOffer.pair_url,
                        t("settings:remote.copiedPairLinkToast")
                      )
                    }
                  >
                    <CopyIcon size={12} />
                    <span>{t("settings:remote.copyPairLinkBtn")}</span>
                  </button>
                </div>
              </div>
            )}

            {(isTunnelRunning || isTunnelTransitioning || pairingOffer) && (
              <div className="remote-tunnel-hero-actions">
                {isTunnelRunning || isTunnelTransitioning ? (
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={tunnelBusy}
                    onClick={() => void handleStopTunnel()}
                  >
                    {t("settings:remote.tunnelStopBtn")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    disabled={tunnelBusy}
                    onClick={() => void handleStartTunnel()}
                  >
                    <QrCodeIcon size={13} />
                    <span>{t("settings:remote.tunnelStartBtn")}</span>
                  </button>
                )}

                {isTunnelRunning && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={generatingQr}
                    onClick={() => void handleGenerateQr(tunnelStatus?.public_url)}
                  >
                    <RefreshIcon size={12} />
                    <span>
                      {generatingQr
                        ? t("settings:remote.generatingQrBtn")
                        : t("settings:remote.refreshQrBtn")}
                    </span>
                  </button>
                )}
              </div>
            )}
          </div>

          {/* Right side of Hero: clean CTA when idle, dedicated spacious QR pedestal when active */}
          <div className="remote-hero-side">
            {pairingOffer?.qr_data_url ? (
              <div className="remote-qr-pedestal">
                <img
                  src={pairingOffer.qr_data_url}
                  alt={t("settings:remote.mobileQrTitle")}
                  className="remote-qr-image-lg"
                />
              </div>
            ) : !isTunnelRunning && !isTunnelTransitioning ? (
              <div className="remote-hero-cta-group">
                <button
                  type="button"
                  className="btn btn-primary remote-hero-primary-btn"
                  disabled={tunnelBusy}
                  onClick={() => void handleStartTunnel()}
                >
                  <QrCodeIcon size={15} />
                  <span>{t("settings:remote.tunnelStartBtn")}</span>
                </button>
                {isRemote && (
                  <button
                    type="button"
                    className="btn"
                    disabled={generatingQr}
                    onClick={() => void handleGenerateQr(remoteServerUrl || undefined)}
                  >
                    {generatingQr
                      ? t("settings:remote.generatingQrBtn")
                      : t("settings:remote.generateQrBtn")}
                  </button>
                )}
              </div>
            ) : null}
          </div>
        </div>

        {/* Collapsible Fixed Domain Drawer (Full Width, 2-Column Form on Desktop) */}
        <div className="remote-advanced-box">
          <button
            type="button"
            className="remote-advanced-toggle"
            onClick={() => setAdvancedOpen((v) => !v)}
            aria-expanded={advancedOpen}
          >
            <span className="remote-advanced-toggle-left">
              <ChevronRightIcon
                size={12}
                className={`remote-advanced-chevron ${advancedOpen ? "is-open" : ""}`}
              />
              <span>{t("settings:remote.advancedFixedToggle")}</span>
            </span>
            {tunnelStatus?.has_named_token && (
              <span className="badge ok">{t("settings:providerSetup.advancedConfiguredTag")}</span>
            )}
          </button>

          {advancedOpen && (
            <form
              className="remote-advanced-form"
              onSubmit={(e) => void handleSaveFixedTunnel(e)}
            >
              <div className="remote-advanced-grid">
                <div className="remote-inline-field">
                  <label className="remote-inline-label" htmlFor="one-fixed-url">
                    {t("settings:remote.fixedUrlLabel")}
                  </label>
                  <input
                    id="one-fixed-url"
                    type="text"
                    inputMode="url"
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    value={fixedUrl}
                    placeholder={t("settings:remote.fixedUrlPlaceholder")}
                    onChange={(e) => setFixedUrl(e.target.value)}
                    onCompositionStart={ime.onCompositionStart}
                    onCompositionEnd={ime.onCompositionEnd}
                  />
                </div>
                <div className="remote-inline-field">
                  <label className="remote-inline-label" htmlFor="one-fixed-token">
                    {t("settings:remote.fixedTokenLabel")}
                  </label>
                  <input
                    id="one-fixed-token"
                    type="password"
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    value={fixedToken}
                    placeholder={
                      tunnelStatus?.has_named_token
                        ? t("settings:remote.fixedTokenSavedPlaceholder")
                        : t("settings:remote.fixedTokenPlaceholder")
                    }
                    onChange={(e) => setFixedToken(e.target.value)}
                    onCompositionStart={ime.onCompositionStart}
                    onCompositionEnd={ime.onCompositionEnd}
                  />
                </div>
              </div>
              <div className="remote-advanced-foot">
                <label className="remote-auto-check">
                  <input
                    type="checkbox"
                    checked={fixedAutoStart}
                    onChange={(e) => setFixedAutoStart(e.target.checked)}
                  />
                  <span>{t("settings:remote.fixedAutoStartLabel")}</span>
                </label>
                <div className="remote-entry-actions">
                  <button
                    type="submit"
                    className="btn btn-primary btn-sm"
                    disabled={savingFixed || !fixedUrl.trim()}
                  >
                    {savingFixed
                      ? t("settings:remote.fixedSavingBtn")
                      : t("settings:remote.fixedSaveBtn")}
                  </button>
                  {tunnelStatus?.has_named_token && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={savingFixed}
                      onClick={() => void handleClearFixedTunnel()}
                    >
                      {t("settings:remote.fixedClearBtn")}
                    </button>
                  )}
                </div>
              </div>
            </form>
          )}
        </div>
      </section>

      {/* Section 2: Full-Width Multi-Machine Compute Cluster */}
      <section className="detail-card remote-section-card">
        <div className="remote-section-head">
          <div className="remote-panel-title-group">
            <span className="remote-panel-icon is-teal" aria-hidden="true">
              <MonitorIcon size={18} />
            </span>
            <div className="remote-panel-title-text">
              <div className="remote-panel-title-row is-inline">
                <h3 className="remote-section-title">{t("settings:remote.pcConnectTitle")}</h3>
                <span className="badge primary">{t("settings:remote.pcConnectBadge")}</span>
                <span className={`badge ${onlineNodeCount > 0 ? "ok" : ""}`}>
                  {t("settings:remote.nodesTitle", { count: clusterNodes.length })}
                </span>
              </div>
              <div className="remote-section-desc">{t("settings:remote.pcConnectDesc")}</div>
            </div>
          </div>
          <div className="remote-cluster-head-actions">
            {!isJoinedToHub && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setJoinModalOpen(true)}
              >
                <LinkIcon size={12} />
                <span>{t("settings:remote.joinClusterBtn")}</span>
              </button>
            )}
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={generatingJoinCmd || pendingInviteAfterTunnel}
              onClick={() => void handleAddComputer()}
            >
              <PlusIcon size={12} />
              <span>
                {generatingJoinCmd || pendingInviteAfterTunnel
                  ? t("settings:remote.generatingNodeJoinBtn")
                  : t("settings:remote.addComputerBtn")}
              </span>
            </button>
          </div>
        </div>

        {/* If this computer is joined as an Edge Worker to another Hub, show calm status banner */}
        {isJoinedToHub && edgeStatus && (
          <div className={`remote-edge-banner is-${edgeStatus.state}`}>
            <div className="remote-edge-banner-main">
              <span
                className={`remote-status-dot ${
                  edgeStatus.state === "connected"
                    ? "is-ok"
                    : edgeStatus.state === "error"
                      ? "is-err"
                      : "is-warn"
                }`}
                aria-hidden="true"
              />
              <div className="remote-edge-banner-text">
                <div className="remote-edge-banner-title">
                  {edgeStatus.state === "connected"
                    ? t("settings:remote.edgeBannerConnected", {
                        hub: edgeStatus.hub_name || edgeStatus.hub_url,
                      })
                    : edgeStatus.state === "error"
                      ? t("settings:remote.edgeBannerError")
                      : t("settings:remote.edgeBannerConnecting")}
                </div>
                <div className="remote-edge-banner-sub">
                  <span>
                    {t("settings:remote.edgeBannerAsName", { name: edgeStatus.node_name })}
                  </span>
                  {edgeStatus.hub_url && (
                    <code className="remote-edge-banner-url">{edgeStatus.hub_url}</code>
                  )}
                </div>
              </div>
            </div>
            <button
              type="button"
              className="btn btn-sm btn-danger-ghost"
              disabled={leavingCluster}
              onClick={() => void handleLeaveCluster()}
            >
              {t("settings:remote.edgeLeaveBtn")}
            </button>
          </div>
        )}

        {/* Auto-tunnel preparation indicator when beginner clicked "Add Computer" before opening tunnel */}
        {pendingInviteAfterTunnel && (
          <div className="remote-tunnel-status-box is-loading" role="status">
            <span className="remote-tunnel-spinner" aria-hidden="true" />
            <span>{t("settings:remote.preparingInviteHint")}</span>
          </div>
        )}

        {/* Zero-CLI Beginner 2-Step Invite Card */}
        {nodeInvite && (
          <div className="remote-invite-card">
            <div className="remote-invite-head">
              <span className="remote-invite-title">{t("settings:remote.inviteReadyTitle")}</span>
              <button
                type="button"
                className="icon-only-btn"
                title={t("common:actions.close")}
                aria-label={t("common:actions.close")}
                onClick={() => {
                  setNodeInvite(null);
                  setCliAdvancedOpen(false);
                }}
              >
                ✕
              </button>
            </div>

            <ol className="remote-invite-steps">
              <li>
                <span className="remote-step-num">1</span>
                <span>{t("settings:remote.inviteStep1")}</span>
              </li>
              <li>
                <span className="remote-step-num">2</span>
                <span>{t("settings:remote.inviteStep2")}</span>
              </li>
            </ol>

            <div className="remote-invite-copy-row">
              <code className="remote-invite-code-preview">{nodeInvite.invite}</code>
              <div className="remote-invite-copy-actions">
                <button
                  type="button"
                  className={`btn btn-sm ${inviteCopied ? "" : "btn-primary"}`}
                  onClick={() => void handleCopyInvite()}
                >
                  {inviteCopied ? <CheckIcon size={13} /> : <CopyIcon size={13} />}
                  <span>
                    {inviteCopied
                      ? t("settings:remote.copiedInviteBtn")
                      : t("settings:remote.copyInviteBtn")}
                  </span>
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={generatingJoinCmd}
                  onClick={() => void handleAddComputer()}
                >
                  <RefreshIcon size={12} />
                  <span>{t("settings:remote.refreshInviteBtn")}</span>
                </button>
              </div>
            </div>

            {/* Quiet collapsible CLI command for headless Linux servers */}
            <div className="remote-cli-disclosure">
              <button
                type="button"
                className="remote-cli-toggle"
                aria-expanded={cliAdvancedOpen}
                onClick={() => setCliAdvancedOpen((v) => !v)}
              >
                <ChevronRightIcon
                  size={11}
                  className={`remote-advanced-chevron ${cliAdvancedOpen ? "is-open" : ""}`}
                />
                <span>{t("settings:remote.cliAdvancedToggle")}</span>
              </button>
              {cliAdvancedOpen && (
                <div className="remote-cli-body">
                  <div className="remote-node-join-hint">{t("settings:remote.nodeJoinHint")}</div>
                  <div className="remote-cmd-box">
                    <code>{nodeInvite.cliCmd}</code>
                    <button
                      type="button"
                      className="icon-only-btn"
                      title={t("common:actions.copy")}
                      aria-label={t("common:actions.copy")}
                      onClick={() =>
                        void handleCopyText(nodeInvite.cliCmd, t("settings:remote.copiedJoinCmdToast"))
                      }
                    >
                      <CopyIcon size={13} />
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {clusterNodes.length > 0 && (
          <div className="remote-nodes-grid">
            {clusterNodes.map((node) => (
              <div key={node.node_id} className="remote-node-row">
                <div className="remote-node-main">
                  <div className="remote-node-name-row">
                    <span
                      className={`remote-node-dot ${node.online ? "is-online" : "is-offline"}`}
                      aria-hidden="true"
                    />
                    <span className="remote-node-name">{node.node_name}</span>
                    {node.is_local ? (
                      <span className="badge ok">{t("settings:remote.nodeLocalTag")}</span>
                    ) : (
                      <span className={`badge ${node.online ? "ok" : ""}`}>
                        {node.online
                          ? t("settings:remote.nodeOnline")
                          : t("settings:remote.nodeOffline")}
                      </span>
                    )}
                    {node.active_jobs > 0 && (
                      <span className="badge primary">
                        {t("settings:remote.nodeActiveJobs", { count: node.active_jobs })}
                      </span>
                    )}
                  </div>
                  <div className="remote-node-chips">
                    {node.os && (
                      <span className="remote-node-arch-tag">
                        {node.arch ? `${node.os}/${node.arch}` : node.os}
                      </span>
                    )}
                    {node.providers.map((pid) => (
                      <span key={pid} className="remote-node-provider-chip">
                        {pid}
                      </span>
                    ))}
                  </div>
                </div>
                {!node.is_local && (
                  <button
                    type="button"
                    className="btn btn-sm btn-danger-ghost"
                    disabled={removingNodeId === node.node_id}
                    onClick={() => void handleRemoveNode(node.node_id)}
                  >
                    {t("settings:remote.nodeRemoveBtn")}
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Section 3: Full-Width Paired Mobile & Browser Devices */}
      <section className="detail-card remote-section-card">
        <div className="remote-section-head">
          <div className="remote-panel-title-group">
            <span className="remote-panel-icon is-slate" aria-hidden="true">
              <SmartphoneIcon size={17} />
            </span>
            <div className="remote-panel-title-text">
              <div className="remote-panel-title-row is-inline">
                <h3 className="remote-section-title">
                  {t("settings:remote.pairedDevicesTitle", { count: pairedDevices.length })}
                </h3>
              </div>
              <div className="remote-section-desc">{t("settings:remote.pairedDevicesDesc")}</div>
            </div>
          </div>
        </div>

        {pairedDevices.length === 0 ? (
          <div className="remote-devices-empty">
            <SmartphoneIcon size={14} />
            <span>{t("settings:remote.pairedDevicesEmpty")}</span>
          </div>
        ) : (
          <div className="remote-devices-grid">
            {pairedDevices.map((dev) => (
              <div key={dev.id} className="remote-device-row">
                <div className="remote-device-left">
                  <span className="remote-device-icon" aria-hidden="true">
                    <SmartphoneIcon size={14} />
                  </span>
                  <div className="remote-device-info">
                    <span className="remote-device-name">{dev.device_name}</span>
                    <span className="remote-device-time">
                      {formatTimestamp(dev.last_seen_at)}
                    </span>
                  </div>
                </div>
                <button
                  type="button"
                  className="btn btn-sm btn-danger-ghost"
                  disabled={revokingId === dev.id}
                  onClick={() => void handleRevokeDevice(dev.id)}
                >
                  {t("settings:remote.revokeDeviceBtn")}
                </button>
              </div>
            ))}
          </div>
        )}
      </section>
      {joinModalOpen && (
        <JoinClusterModal
          defaultNodeName={defaultLocalNodeName}
          onClose={() => setJoinModalOpen(false)}
        />
      )}
    </div>
  );

  if (onBack) {
    return (
      <SettingsSubpageShell
        title={t("settings:remote.title")}
        summary={summaryNodes}
        actions={topHeaderActions}
        bare
        onBack={onBack}
      >
        {stackedSections}
      </SettingsSubpageShell>
    );
  }

  return (
    <CollapsibleCard
      title={t("settings:remote.title")}
      subtitle={t("settings:remote.desc")}
      collapsed={collapsed}
      onToggle={() => onToggle?.()}
      summary={summaryNodes}
      actions={topHeaderActions}
    >
      {stackedSections}
    </CollapsibleCard>
  );
};
