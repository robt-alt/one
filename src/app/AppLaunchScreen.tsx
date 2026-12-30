import { useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { BootstrapStage } from "@/app/store";

interface AppLaunchScreenProps {
  ready: boolean;
  stage: BootstrapStage;
  error: string | null;
  onRetry: () => void;
  secondaryActionLabel?: string;
  onSecondaryAction?: () => void;
}

const INITIAL_PROGRESS = 0.08;

function applyProgressFill(el: HTMLDivElement, progress: number) {
  const clamped = Math.max(0, Math.min(1, progress));
  el.style.transform = `scaleX(${clamped.toFixed(4)})`;
}

/**
 * Minimalist pure-white startup screen with a slim horizontal progress bar.
 * Tracks real bootstrap milestones at 60/120fps via GPU scaleX, then dissolves cleanly.
 */
export const AppLaunchScreen: React.FC<AppLaunchScreenProps> = ({
  ready,
  stage,
  error,
  onRetry,
  secondaryActionLabel,
  onSecondaryAction,
}) => {
  const { t } = useTranslation("common");
  const [mounted, setMounted] = useState(!ready);
  const [fadingOut, setFadingOut] = useState(false);

  const barFillRef = useRef<HTMLDivElement>(null);
  const progressRef = useRef(ready ? 1 : INITIAL_PROGRESS);
  const readyRef = useRef(ready);
  const stageRef = useRef(stage);
  const errorRef = useRef(error);
  const doneTriggeredRef = useRef(false);

  readyRef.current = ready;
  stageRef.current = stage;
  errorRef.current = error;

  useEffect(() => {
    if (!ready) {
      setMounted(true);
      setFadingOut(false);
      doneTriggeredRef.current = false;
    }
  }, [ready]);

  useEffect(() => {
    if (!mounted) return;
    let rafId = 0;
    let fadeTimer = 0;
    let unmountTimer = 0;
    let lastTime = performance.now();

    const tick = (now: number) => {
      const dt = Math.min(0.05, Math.max(0.001, (now - lastTime) / 1000));
      lastTime = now;

      let p = progressRef.current;

      if (errorRef.current) {
        // Hold current progress gently on error while showing retry actions.
        p = Math.max(INITIAL_PROGRESS, p);
      } else if (readyRef.current) {
        // Sweep cleanly to 100% completion.
        const remaining = 1 - p;
        const speed = Math.max(1.4, remaining * 3.6);
        p = Math.min(1, p + dt * speed);
      } else {
        // Track real bootstrap milestones with a gentle trickle so motion stays alive.
        const stageCap =
          stageRef.current === "loading_room"
            ? 0.86
            : stageRef.current === "loading_data"
              ? 0.68
              : 0.28;
        if (p < stageCap) {
          const speed = Math.max(0.42, (stageCap - p) * 2.1);
          p = Math.min(stageCap, p + dt * speed);
        } else if (p < 0.92) {
          p = Math.min(0.92, p + dt * 0.06);
        }
      }

      progressRef.current = p;
      if (barFillRef.current) {
        applyProgressFill(barFillRef.current, p);
      }

      if (readyRef.current && !errorRef.current && p >= 0.999) {
        if (!doneTriggeredRef.current) {
          doneTriggeredRef.current = true;
          fadeTimer = window.setTimeout(() => setFadingOut(true), 80);
          unmountTimer = window.setTimeout(() => setMounted(false), 320);
        }
        return;
      }

      if (!errorRef.current) {
        rafId = window.requestAnimationFrame(tick);
      }
    };

    if (barFillRef.current) {
      applyProgressFill(barFillRef.current, progressRef.current);
    }
    rafId = window.requestAnimationFrame(tick);

    return () => {
      window.cancelAnimationFrame(rafId);
      if (fadeTimer) window.clearTimeout(fadeTimer);
      if (unmountTimer) window.clearTimeout(unmountTimer);
    };
  }, [mounted, error]);

  if (!mounted) return null;

  return (
    <div
      className={`app-launch-screen ${fadingOut ? "is-fading" : ""}`}
      style={ready && !error ? { pointerEvents: "none" } : undefined}
      role="status"
      aria-live="polite"
      aria-busy={!ready && !error}
      aria-label={t("launch.loadingData")}
    >
      <div className="app-launch-center">
        <div
          className={`app-launch-progress-track ${error ? "is-error" : ""}`}
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(progressRef.current * 100)}
        >
          <div ref={barFillRef} className="app-launch-progress-fill" />
        </div>

        {error && (
          <div className="app-launch-error">
            <div className="app-launch-error-title">{t("launch.errorTitle")}</div>
            <div className="app-launch-error-msg">{error}</div>
            <div className="app-launch-error-actions">
              <button type="button" className="btn btn-primary" onClick={onRetry}>
                {t("launch.retryBtn")}
              </button>
              {secondaryActionLabel && onSecondaryAction && (
                <button type="button" className="btn" onClick={onSecondaryAction}>
                  {secondaryActionLabel}
                </button>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
