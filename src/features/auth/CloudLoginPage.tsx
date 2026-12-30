import { useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import oneLogoUrl from "@/assets/one-logo.png";
import { useAppStore } from "@/app/store";
import { OtpCodeInput } from "@/features/auth/OtpCodeInput";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const DEFAULT_TEAM_SERVER_URL =
  (import.meta.env.VITE_TEAM_SERVER_URL as string | undefined)?.trim() ||
  "http://127.0.0.1:8788";

interface CloudLoginPageProps {
  /** Allows Esc dismissal when opened from inside an active workspace. */
  allowEscapeClose: boolean;
  initialServerUrl?: string;
  reason?: string;
  onUseLocalMode: () => void;
  onSignedIn: () => void;
}

/**
 * Frameless, left-aligned minimalist authentication screen for One:
 * - Pure white macOS canvas with zero top-bar clutter or outer card borders
 * - Direct Email -> 6-digit OTP verification flow
 * - Clean 1-click Local-Only Mode fallback
 */
export const CloudLoginPage: React.FC<CloudLoginPageProps> = ({
  allowEscapeClose,
  initialServerUrl,
  reason,
  onUseLocalMode,
  onSignedIn,
}) => {
  const { t } = useTranslation("common");
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const setCloudAuth = useAppStore((s) => s.setCloudAuth);
  const refreshCloudTeams = useAppStore((s) => s.refreshCloudTeams);
  const openTeamOnboarding = useAppStore((s) => s.openTeamOnboarding);
  const toast = useAppStore((s) => s.toast);

  const serverUrl = (initialServerUrl || cloudAuth.server_url || DEFAULT_TEAM_SERVER_URL).trim();

  const [step, setStep] = useState<"email" | "otp">("email");
  const [email, setEmail] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState("");
  const [otpShakeNonce, setOtpShakeNonce] = useState(0);
  const [deliveryMode, setDeliveryMode] = useState<string>("");
  const [devCode, setDevCode] = useState<string | null>(null);
  const [cooldownLeft, setCooldownLeft] = useState(0);

  const emailInputRef = useRef<HTMLInputElement>(null);
  const verifyingRef = useRef(false);

  const goBackToEmail = () => {
    setStep("email");
    setFormError("");
    setCode("");
    window.setTimeout(() => {
      emailInputRef.current?.focus();
      emailInputRef.current?.select();
    }, 50);
  };

  useEscapeKey(!busy && (step === "otp" || allowEscapeClose), () => {
    if (step === "otp") {
      goBackToEmail();
      return;
    }
    if (allowEscapeClose) {
      onUseLocalMode();
    }
  });

  useEffect(() => {
    if (cooldownLeft <= 0) return;
    const timer = window.setInterval(() => {
      setCooldownLeft((cur) => (cur <= 1 ? 0 : cur - 1));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [cooldownLeft]);

  useEffect(() => {
    if (step === "email") {
      const timer = window.setTimeout(() => {
        emailInputRef.current?.focus();
      }, 50);
      return () => window.clearTimeout(timer);
    }
  }, [step]);

  const trimmedEmail = email.trim();
  const isEmailValid = EMAIL_RE.test(trimmedEmail);
  const cleanDigits = code.replace(/\D+/g, "").slice(0, 6);
  const isOtpComplete = cleanDigits.length === 6;

  const handleSendOtp = async () => {
    if (!serverUrl) {
      setFormError(t("cloudAuth.serverUrlRequired"));
      return;
    }
    if (!isEmailValid) {
      setFormError(t("cloudAuth.emailRequired"));
      emailInputRef.current?.focus();
      return;
    }
    setBusy(true);
    setFormError("");
    try {
      const res = await ipc.requestCloudOtp({
        server_url: serverUrl,
        email: trimmedEmail,
      });
      setEmail(res.email);
      setDeliveryMode(res.delivery_mode);
      setDevCode(res.dev_code || null);
      setCooldownLeft(res.cooldown_secs || 60);
      setCode("");
      setStep("otp");
      toast(
        res.delivery_mode === "console"
          ? t("cloudAuth.otpSentConsoleToast")
          : t("cloudAuth.otpSentEmailToast", { email: res.email })
      );
    } catch (e) {
      setFormError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const handleVerifyOtp = async (overrideCode?: string) => {
    if (verifyingRef.current) return;
    const targetCode = (overrideCode ?? code).replace(/\D+/g, "").slice(0, 6);
    if (targetCode.length !== 6) {
      setFormError(t("cloudAuth.codeLengthError"));
      setOtpShakeNonce((n) => n + 1);
      return;
    }
    verifyingRef.current = true;
    setBusy(true);
    setFormError("");
    try {
      const nextAuth = await ipc.verifyCloudOtp({
        server_url: serverUrl,
        email: email.trim(),
        code: targetCode,
      });
      setCloudAuth(nextAuth);
      const snap = await refreshCloudTeams();
      toast(
        t("cloudAuth.signedInToast", {
          email: nextAuth.user?.email || email.trim(),
        })
      );
      if (snap && snap.teams.length === 0) {
        openTeamOnboarding();
      } else {
        onSignedIn();
      }
    } catch (e) {
      setFormError((e as Error).message);
      setOtpShakeNonce((n) => n + 1);
    } finally {
      verifyingRef.current = false;
      setBusy(false);
    }
  };

  const handleUseLocalMode = () => {
    if (busy) return;
    onUseLocalMode();
  };

  return (
    <div className="cauth-min-page one-view-enter" role="main" aria-label={t("cloudAuth.pageTitle")}>
      <header className="cauth-page-dragbar" data-tauri-drag-region />

      <div className="cauth-min-center">
        <div className="cauth-min-col">
          <div className="cauth-min-brand" aria-hidden="true">
            <img src={oneLogoUrl} alt="" className="cauth-orb-img" draggable={false} />
          </div>

          {step === "email" ? (
            <div key="min-email" className="cauth-min-step">
              <h1 className="cauth-min-title">{t("cloudAuth.pageTitle")}</h1>
              <p className="cauth-min-sub">{reason || t("cloudAuth.pageSubtitle")}</p>

              <div className="cauth-min-form">
                <label className="cauth-min-label" htmlFor="cauth-email-input">
                  {t("cloudAuth.emailShortLabel")}
                </label>
                <input
                  ref={emailInputRef}
                  id="cauth-email-input"
                  type="email"
                  autoComplete="email"
                  className={`cauth-min-input ${formError ? "is-error" : ""}`}
                  value={email}
                  placeholder={t("cloudAuth.pageEmailPlaceholder")}
                  disabled={busy}
                  onChange={(e) => {
                    setEmail(e.target.value);
                    if (formError) setFormError("");
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !busy) {
                      e.preventDefault();
                      void handleSendOtp();
                    }
                  }}
                />

                {formError && (
                  <div className="cauth-min-err" role="alert">
                    <span>{formError}</span>
                  </div>
                )}

                <button
                  type="button"
                  className={`cauth-min-primary ${isEmailValid ? "is-ready" : ""}`}
                  disabled={busy || !trimmedEmail}
                  onClick={() => void handleSendOtp()}
                >
                  {busy ? (
                    <>
                      <span className="cauth-spinner" aria-hidden="true" />
                      <span>{t("cloudAuth.sendingOtp")}</span>
                    </>
                  ) : (
                    <span>{t("cloudAuth.continueBtn")}</span>
                  )}
                </button>
              </div>

              <div className="cauth-min-divider" aria-hidden="true">
                <span>{t("cloudAuth.orDivider")}</span>
              </div>

              <button
                type="button"
                className="cauth-min-secondary"
                disabled={busy}
                onClick={handleUseLocalMode}
              >
                {t("cloudAuth.useLocalModeBtn")}
              </button>
            </div>
          ) : (
            <div key="min-otp" className="cauth-min-step">
              <h1 className="cauth-min-title">{t("cloudAuth.otpPageTitle")}</h1>
              <p className="cauth-min-sub">
                {t("cloudAuth.otpInlineSent", { email })}{" "}
                <button
                  type="button"
                  className="cauth-min-inline-link"
                  disabled={busy}
                  onClick={goBackToEmail}
                >
                  {t("cloudAuth.changeEmailBtn")}
                </button>
              </p>

              {deliveryMode === "console" && (
                <div className="cauth-min-console">
                  <span>{t("cloudAuth.consoleDeliveryHintShort")}</span>
                  {devCode && (
                    <button
                      type="button"
                      className="cauth-min-dev-link"
                      disabled={busy}
                      onClick={() => {
                        setCode(devCode);
                        void handleVerifyOtp(devCode);
                      }}
                    >
                      {t("cloudAuth.devCodeQuickFill", { code: devCode })}
                    </button>
                  )}
                </div>
              )}

              <div className="cauth-min-form">
                <OtpCodeInput
                  value={cleanDigits}
                  disabled={busy}
                  hasError={Boolean(formError)}
                  shakeNonce={otpShakeNonce}
                  ariaLabel={t("cloudAuth.otpLabel")}
                  onChange={(nextCode) => {
                    setCode(nextCode);
                    if (formError) setFormError("");
                  }}
                  onComplete={(fullCode) => {
                    void handleVerifyOtp(fullCode);
                  }}
                />

                {formError && (
                  <div className="cauth-min-err" role="alert">
                    <span>{formError}</span>
                  </div>
                )}

                <button
                  type="button"
                  className={`cauth-min-primary ${isOtpComplete ? "is-ready" : ""}`}
                  disabled={busy || !isOtpComplete}
                  onClick={() => void handleVerifyOtp()}
                >
                  {busy ? (
                    <>
                      <span className="cauth-spinner" aria-hidden="true" />
                      <span>{t("cloudAuth.verifyingOtp")}</span>
                    </>
                  ) : (
                    <span>{t("cloudAuth.verifyAndSignInBtn")}</span>
                  )}
                </button>

                <div className="cauth-min-otp-foot">
                  <button
                    type="button"
                    className="cauth-min-inline-link"
                    disabled={busy || cooldownLeft > 0}
                    onClick={() => void handleSendOtp()}
                  >
                    {cooldownLeft > 0
                      ? t("cloudAuth.resendCountdown", { seconds: cooldownLeft })
                      : t("cloudAuth.resendBtn")}
                  </button>
                  <button
                    type="button"
                    className="cauth-min-muted-link"
                    disabled={busy}
                    onClick={handleUseLocalMode}
                  >
                    {t("cloudAuth.useLocalModeBtn")}
                  </button>
                </div>
              </div>
            </div>
          )}
        </div>
      </div>

      <footer className="cauth-min-footer">{t("cloudAuth.privacyNoteShort")}</footer>
    </div>
  );
};
