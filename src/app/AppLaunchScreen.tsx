import { useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import oneLogoUrl from "@/assets/one-logo.png";
import type { BootstrapStage } from "@/app/store";

interface AppLaunchScreenProps {
  ready: boolean;
  stage: BootstrapStage;
  error: string | null;
  onRetry: () => void;
  secondaryActionLabel?: string;
  onSecondaryAction?: () => void;
}

const FEATHER_DEG = 18;

function applyRadialSweepMask(el: HTMLImageElement, progress: number) {
  if (progress <= 0.001) {
    el.style.opacity = "0";
    el.style.webkitMaskImage = "";
    el.style.maskImage = "";
    return;
  }
  el.style.opacity = "1";
  if (progress >= 0.999) {
    el.style.webkitMaskImage = "none";
    el.style.maskImage = "none";
    return;
  }
  const sweep = progress * (360 + FEATHER_DEG);
  const solidEnd = Math.max(0, Math.min(360, sweep - FEATHER_DEG));
  const fadeEnd = Math.max(0, Math.min(360, sweep));
  const mask = `conic-gradient(from 0deg, #000 0deg, #000 ${solidEnd.toFixed(1)}deg, transparent ${fadeEnd.toFixed(1)}deg, transparent 360deg)`;
  el.style.webkitMaskImage = mask;
  el.style.maskImage = mask;
}

/**
 * Minimalist pure-white startup screen centered on the circular One orb.
 * Color sweeps smoothly clockwise (0° -> 360°) around the gray glass ring like a
 * radial loader as startup progresses, then dissolves cleanly into the hydrated app.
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
  const [completed, setCompleted] = useState(false);
  const [fadingOut, setFadingOut] = useState(false);

  const colorImgRef = useRef<HTMLImageElement>(null);
  const progressRef = useRef(ready ? 1 : 0);
  const readyRef = useRef(ready);
  const stageRef = useRef(stage);
  const errorRef = useRef(error);
  const doneTriggeredRef = useRef(false);

  readyRef.current = ready;
  stageRef.current = stage;
  errorRef.current = error;

  // Drive a 60/120fps clockwise conic sweep directly on the color layer (zero React re-renders).
  useEffect(() => {
    if (!ready) {
      setMounted(true);
      setCompleted(false);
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
        // Gently recede back to grayscale on error.
        p = Math.max(0, p - dt * 2.2);
      } else if (readyRef.current) {
        // Sweep cleanly through the remaining arc to a crisp 360° completion.
        const remaining = 1 - p;
        const speed = Math.max(1.25, remaining * 3.2);
        p = Math.min(1, p + dt * speed);
      } else {
        // Track real bootstrap milestones with a gentle trickle so the ring visibly keeps filling.
        const stageCap =
          stageRef.current === "loading_room"
            ? 0.86
            : stageRef.current === "loading_data"
              ? 0.68
              : 0.24;
        if (p < stageCap) {
          const speed = Math.max(0.42, (stageCap - p) * 2.1);
          p = Math.min(stageCap, p + dt * speed);
        } else if (p < 0.92) {
          p = Math.min(0.92, p + dt * 0.07);
        }
      }

      progressRef.current = p;
      if (colorImgRef.current) {
        applyRadialSweepMask(colorImgRef.current, p);
      }

      if (readyRef.current && !errorRef.current && p >= 0.999) {
        if (!doneTriggeredRef.current) {
          doneTriggeredRef.current = true;
          setCompleted(true);
          fadeTimer = window.setTimeout(() => setFadingOut(true), 100);
          unmountTimer = window.setTimeout(() => setMounted(false), 360);
        }
        return;
      }

      rafId = window.requestAnimationFrame(tick);
    };

    if (colorImgRef.current) {
      applyRadialSweepMask(colorImgRef.current, progressRef.current);
    }
    rafId = window.requestAnimationFrame(tick);

    return () => {
      window.cancelAnimationFrame(rafId);
      if (fadeTimer) window.clearTimeout(fadeTimer);
      if (unmountTimer) window.clearTimeout(unmountTimer);
    };
  }, [mounted]);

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
        <div className={`app-launch-orb ${completed ? "is-ready" : ""}`}>
          <img
            src={oneLogoUrl}
            alt=""
            className="app-launch-orb-img is-gray"
            draggable={false}
          />
          <img
            ref={colorImgRef}
            src={oneLogoUrl}
            alt="One"
            className="app-launch-orb-img is-color"
            draggable={false}
          />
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
