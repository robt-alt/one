import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import oneLogoUrl from "@/assets/one-logo.png";
import { useAppStore } from "@/app/store";
import { getSpaceDisplayName } from "@/features/spaces/spaceUtils";
import {
  type BoxRect,
  computePopoverPosition,
  MODAL_SUB_TOURS,
  type ModalSubTourId,
  OUTER_TOUR_STEPS,
  SUB_POPOVER_WIDTH,
  type TourStepId,
} from "@/features/onboarding/tourConfig";
import { applyLocale } from "@/i18n";
import { ipc } from "@/shared/api/ipcClient";
import { isDownloadActive } from "@/shared/ui/RuntimeProgressBar";

function measureElementRect(selector: string, padding: number): BoxRect | null {
  const el = document.querySelector(selector);
  if (!(el instanceof HTMLElement)) return null;
  const r = el.getBoundingClientRect();
  if (r.width === 0 || r.height === 0) return null;
  const vh = window.innerHeight;
  const vw = window.innerWidth;
  const top = Math.max(0, r.top - padding);
  const left = Math.max(0, r.left - padding);
  const bottom = Math.min(vh, r.bottom + padding);
  const right = Math.min(vw, r.right + padding);
  if (bottom <= top || right <= left) return null;
  return {
    top,
    left,
    width: right - left,
    height: bottom - top,
  };
}

export const SpotlightTour: React.FC = () => {
  const { t, i18n } = useTranslation(["onboarding", "common"]);
  const tab = useAppStore((s) => s.tab);
  const setTab = useAppStore((s) => s.setTab);
  const providers = useAppStore((s) => s.providers);
  const settings = useAppStore((s) => s.settings);
  const agents = useAppStore((s) => s.agents);
  const spaces = useAppStore((s) => s.spaces);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const messages = useAppStore((s) => s.messages);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const activeModal = useAppStore((s) => s.activeModal);
  const setupProviderId = useAppStore((s) => s.setupProviderId);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const toast = useAppStore((s) => s.toast);

  const readyCliProviders = useMemo(
    () => providers.filter((p) => p.capabilities?.transport !== "local_http" && p.available),
    [providers]
  );
  const nonAdminAgents = useMemo(
    () => agents.filter((a) => a.id !== settings.default_admin_agent_id),
    [agents, settings.default_admin_agent_id]
  );
  const groupRooms = useMemo(
    () => rooms.filter((r) => r.kind === "group" && !r.dissolved_at),
    [rooms]
  );

  const activeDownload = isDownloadActive(downloadState);

  const [adminConfirmed, setAdminConfirmed] = useState(() => {
    if (
      settings.default_admin_provider === "builtin" ||
      settings.default_admin_provider === "ollama"
    ) {
      return true;
    }
    return nonAdminAgents.length > 0 || groupRooms.length > 0;
  });

  // Start a brand-new user with the language picker card; resume directly if interrupted mid-tour.
  const [languageChosen, setLanguageChosen] = useState<boolean>(() => {
    return (
      adminConfirmed ||
      activeDownload ||
      nonAdminAgents.length > 0 ||
      groupRooms.length > 0
    );
  });

  const [stepIndex, setStepIndex] = useState<number>(() => {
    if (readyCliProviders.length === 0) return 0;
    if (nonAdminAgents.length > 0 && spaces.length > 1) return 4;
    if (nonAdminAgents.length > 0) return 3;
    if (adminConfirmed || activeDownload) return 2;
    return 0;
  });

  const [targetRect, setTargetRect] = useState<BoxRect | null>(null);
  const [modalRect, setModalRect] = useState<BoxRect | null>(null);
  const [modalOpenInDom, setModalOpenInDom] = useState(false);
  const [modalGuideCollapsed, setModalGuideCollapsed] = useState(false);
  const [subStepIndex, setSubStepIndex] = useState(0);
  const [subInputFilled, setSubInputFilled] = useState(true);
  const [subTourDismissed, setSubTourDismissed] = useState(false);
  const [scrollLocked, setScrollLocked] = useState(false);
  const [nudgeTick, setNudgeTick] = useState(0);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const [popoverHeight, setPopoverHeight] = useState(210);
  const finishingRef = useRef(false);
  const initialGroupCountRef = useRef(groupRooms.length);

  const step = OUTER_TOUR_STEPS[stepIndex];
  const anyModalOpen = Boolean(activeModal || setupProviderId || modalOpenInDom);

  // Activate section-by-section spotlight inside the first-time AgentTemplateModal.
  const activeSubTourId: ModalSubTourId | null = useMemo(() => {
    if (
      step.id === "friends" &&
      activeModal?.type === "agentTemplate" &&
      nonAdminAgents.length === 0 &&
      !subTourDismissed
    ) {
      return "agentTemplate";
    }
    return null;
  }, [step.id, activeModal, nonAdminAgents.length, subTourDismissed]);

  const activeSubSteps = activeSubTourId ? MODAL_SUB_TOURS[activeSubTourId] : null;
  const activeSubStep =
    activeSubSteps && subStepIndex < activeSubSteps.length ? activeSubSteps[subStepIndex] : null;

  // Reset sub-tour dismissal whenever the modal closes.
  useEffect(() => {
    if (!activeModal) {
      setSubTourDismissed(false);
    }
  }, [activeModal]);

  useEffect(() => {
    setSubStepIndex(0);
    setSubInputFilled(true);
  }, [activeSubTourId]);

  const completeTour = useCallback(
    (silent = false) => {
      if (finishingRef.current) return;
      finishingRef.current = true;
      void ipc
        .completeAdminOnboarding()
        .then(() => {
          if (!silent) {
            toast(t("onboarding:tour.completedToast"));
          }
        })
        .catch(() => {
          finishingRef.current = false;
        });
    },
    [toast, t]
  );

  // Listen for explicit Admin configuration events from LocalModelsModal & AdminOnboardingModal.
  useEffect(() => {
    const onConfigured = () => setAdminConfirmed(true);
    window.addEventListener("one:tour-admin-configured", onConfigured);
    return () => window.removeEventListener("one:tour-admin-configured", onConfigured);
  }, []);

  useEffect(() => {
    if (
      settings.default_admin_provider === "builtin" &&
      localRuntime?.engine_installed &&
      localRuntime.models.some((m) => m.installed)
    ) {
      setAdminConfirmed(true);
    }
  }, [settings.default_admin_provider, localRuntime]);

  // Detect any modal overlay (including local-state modals like AcpAgentsModal / LocalModelsModal)
  // and track its card box so the non-blocking tip pill + side guide card dock beside it.
  useEffect(() => {
    const checkModal = () => {
      const backdrop = document.querySelector(".modal-backdrop");
      const open = Boolean(backdrop);
      setModalOpenInDom(open);
      if (open) {
        const card = backdrop?.querySelector(".modal-card");
        if (card instanceof HTMLElement) {
          const r = card.getBoundingClientRect();
          if (r.width > 0 && r.height > 0) {
            setModalRect({ top: r.top, left: r.left, width: r.width, height: r.height });
            return;
          }
        }
      }
      setModalRect(null);
    };
    checkModal();
    const obs = new MutationObserver(checkModal);
    obs.observe(document.body, { childList: true, subtree: true, attributes: true });
    window.addEventListener("resize", checkModal);
    return () => {
      obs.disconnect();
      window.removeEventListener("resize", checkModal);
    };
  }, []);

  useEffect(() => {
    setModalGuideCollapsed(false);
  }, [stepIndex, anyModalOpen]);

  // Keep baseline room count fresh before entering the final Chief Home step.
  useEffect(() => {
    if (step.id !== "firstMessage") {
      initialGroupCountRef.current = groupRooms.length;
    }
  }, [step.id, groupRooms.length]);

  // Automatically navigate to the required v4 tab & sub-view for each outer step.
  useEffect(() => {
    if (!languageChosen || finishingRef.current) return;
    if (step.id === "firstMessage") {
      startNewChiefChat(null);
      return;
    }
    if (useAppStore.getState().tab !== step.tab) {
      setTab(step.tab);
    }
    if (step.id === "friends") {
      useAppStore.getState().setTeamSubView("allAgents");
      return;
    }
    if (step.expandSettingsSection) {
      const section = step.expandSettingsSection;
      useAppStore.getState().openTeamCliAccess();
      if (section === "localRuntime") {
        void refreshLocalRuntime(false);
      }
    }
  }, [
    languageChosen,
    step.id,
    step.tab,
    step.expandSettingsSection,
    setTab,
    refreshLocalRuntime,
    startNewChiefChat,
  ]);

  // Complete onboarding the instant the user launches their first Chief prompt or sends a message.
  useEffect(() => {
    if (step.id !== "firstMessage" || finishingRef.current) return;
    const createdNewRoom = groupRooms.length > initialGroupCountRef.current;
    const hasUserMessage = Boolean(
      activeRoomId &&
        messages.some((m) => m.room_id === activeRoomId && m.sender_type === "user")
    );
    if (!createdNewRoom && !hasUserMessage) return;
    completeTour(false);
  }, [step.id, groupRooms.length, activeRoomId, messages, completeTour]);

  // Position the highlighted outer target into view on step change, then lock outer scroll.
  useEffect(() => {
    if (!languageChosen || anyModalOpen) return;
    setScrollLocked(false);
    const timer = window.setTimeout(() => {
      const el = document.querySelector(`[data-tour="${step.target}"]`);
      if (el instanceof HTMLElement) {
        const elHeight = el.getBoundingClientRect().height;
        el.scrollIntoView({
          behavior: "auto",
          block: elHeight > window.innerHeight - 100 ? "start" : "center",
        });
      }
      setScrollLocked(true);
      window.requestAnimationFrame(() => window.dispatchEvent(new Event("resize")));
    }, 110);
    return () => window.clearTimeout(timer);
  }, [languageChosen, step.target, tab, anyModalOpen]);

  // Enforce scroll lock while welcome card or outer spotlight is visible (released for modals).
  useEffect(() => {
    const lockOuter = !anyModalOpen;
    document.body.classList.toggle(
      "tour-scroll-locked",
      (!languageChosen || scrollLocked) && lockOuter
    );
    if (!lockOuter) {
      return () => {
        document.body.classList.remove("tour-scroll-locked");
      };
    }

    const isAllowedScrollable = (target: EventTarget | null): boolean => {
      if (!(target instanceof Element)) return false;
      return Boolean(
        target.closest(
          "textarea, .ui-select-menu, .tour-popover, .tm-table-body, .space-switcher-list"
        )
      );
    };

    const blockScroll = (e: Event) => {
      if (isAllowedScrollable(e.target)) return;
      e.preventDefault();
    };

    const blockScrollKeys = (e: KeyboardEvent) => {
      const target = e.target;
      if (
        target instanceof HTMLElement &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (
        e.key === "PageUp" ||
        e.key === "PageDown" ||
        e.key === "Home" ||
        e.key === "End" ||
        e.key === "ArrowUp" ||
        e.key === "ArrowDown" ||
        e.key === " "
      ) {
        e.preventDefault();
      }
    };

    window.addEventListener("wheel", blockScroll, { passive: false, capture: true });
    window.addEventListener("touchmove", blockScroll, { passive: false, capture: true });
    window.addEventListener("keydown", blockScrollKeys, { capture: true });

    return () => {
      document.body.classList.remove("tour-scroll-locked");
      window.removeEventListener("wheel", blockScroll, true);
      window.removeEventListener("touchmove", blockScroll, true);
      window.removeEventListener("keydown", blockScrollKeys, true);
    };
  }, [languageChosen, scrollLocked, anyModalOpen]);

  // Track required text input inside modal sub-steps and keep the highlighted section visible.
  useEffect(() => {
    if (!activeSubStep) {
      setSubInputFilled(true);
      return;
    }
    const checkInput = () => {
      if (!activeSubStep.requireNonEmptyInput) {
        setSubInputFilled(true);
        return;
      }
      const container = document.querySelector(`[data-tour="${activeSubStep.target}"]`);
      const input = container?.querySelector("input");
      const val = input instanceof HTMLInputElement ? input.value.trim() : "";
      setSubInputFilled(val.length > 0);
    };

    checkInput();
    const timer = window.setTimeout(() => {
      const container = document.querySelector(`[data-tour="${activeSubStep.target}"]`);
      if (container instanceof HTMLElement) {
        container.scrollIntoView({ behavior: "auto", block: "nearest" });
        if (activeSubStep.requireNonEmptyInput) {
          const input = container.querySelector<HTMLInputElement>("input");
          if (input && !input.value.trim()) {
            input.focus();
          }
        }
      }
      checkInput();
      window.requestAnimationFrame(() => window.dispatchEvent(new Event("resize")));
    }, 60);

    document.addEventListener("input", checkInput, true);
    document.addEventListener("change", checkInput, true);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("input", checkInput, true);
      document.removeEventListener("change", checkInput, true);
    };
  }, [activeSubStep]);

  // Continuously measure the active spotlight target (outer step OR in-modal sub-step).
  const activeTargetSelector = activeSubStep
    ? `[data-tour="${activeSubStep.target}"]`
    : `[data-tour="${step.target}"]`;
  const activeTargetPadding = activeSubStep ? activeSubStep.padding : step.padding;

  const measureTarget = useCallback(() => {
    const primaryRect = measureElementRect(activeTargetSelector, activeTargetPadding);
    if (!activeSubStep && step.id === "space" && primaryRect) {
      const popoverRect = measureElementRect(".space-switcher-popover", 6);
      if (popoverRect) {
        const top = Math.min(primaryRect.top, popoverRect.top);
        const left = Math.min(primaryRect.left, popoverRect.left);
        const right = Math.max(
          primaryRect.left + primaryRect.width,
          popoverRect.left + popoverRect.width
        );
        const bottom = Math.max(
          primaryRect.top + primaryRect.height,
          popoverRect.top + popoverRect.height
        );
        setTargetRect({ top, left, width: right - left, height: bottom - top });
        return;
      }
    }
    setTargetRect(primaryRect);
  }, [activeSubStep, step.id, activeTargetSelector, activeTargetPadding]);

  useEffect(() => {
    let rafId = 0;
    const schedule = () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(measureTarget);
    };

    schedule();
    const timer = window.setTimeout(schedule, 120);
    window.addEventListener("resize", schedule);
    window.addEventListener("scroll", schedule, true);

    const obs = new MutationObserver(schedule);
    obs.observe(document.body, { childList: true, subtree: true, attributes: true });

    return () => {
      window.cancelAnimationFrame(rafId);
      window.clearTimeout(timer);
      window.removeEventListener("resize", schedule);
      window.removeEventListener("scroll", schedule, true);
      obs.disconnect();
    };
  }, [measureTarget, languageChosen, tab, anyModalOpen, subStepIndex]);

  useEffect(() => {
    const el = popoverRef.current;
    if (!el) return;
    const updateHeight = () => setPopoverHeight(el.getBoundingClientRect().height);
    updateHeight();
    const ro = new ResizeObserver(updateHeight);
    ro.observe(el);
    return () => ro.disconnect();
  }, [
    stepIndex,
    subStepIndex,
    anyModalOpen,
    activeSubTourId,
    readyCliProviders.length,
    nonAdminAgents.length,
    activeDownload,
  ]);

  const ensureTempCliFallbackIfDownloading = async () => {
    if (!activeDownload) return;
    const curAdminProv = settings.default_admin_provider;
    const curAvail = providers.find((p) => p.id === curAdminProv)?.available;
    if (!curAvail && readyCliProviders.length > 0) {
      const fallback = readyCliProviders[0];
      try {
        await ipc.configureAdmin({
          provider: fallback.id,
          model: "",
          effort: "low",
          mark_onboarded: false,
        });
        toast(t("onboarding:tour.tempFallbackToast", { provider: fallback.label }));
      } catch {
        // non-blocking
      }
    }
  };

  const handleAdvanceStep = async () => {
    if (step.id === "admin") {
      await ensureTempCliFallbackIfDownloading();
    }
    if (stepIndex < OUTER_TOUR_STEPS.length - 1) {
      setStepIndex((i) => i + 1);
    }
  };

  const stepSatisfied: Record<TourStepId, boolean> = {
    cli: readyCliProviders.length > 0,
    admin: adminConfirmed || activeDownload || readyCliProviders.length > 0,
    friends: nonAdminAgents.length > 0,
    space: true,
    firstMessage: false,
  };

  const activeSpace = useMemo(
    () => spaces.find((sp) => sp.id === activeSpaceId) || spaces[0] || null,
    [spaces, activeSpaceId]
  );
  const activeSpaceName = getSpaceDisplayName(activeSpace, t("common:spaces.defaultName"));

  const canNext = stepSatisfied[step.id];
  const currentLocale = (i18n.language || settings.locale || "zh-CN").startsWith("en")
    ? "en-US"
    : "zh-CN";
  const downloadPct = Math.max(0, Math.min(100, Math.round(downloadState?.percent || 0)));

  const handleLocaleSwitch = (nextLocale: "zh-CN" | "en-US") => {
    if (nextLocale === currentLocale) return;
    applyLocale(nextLocale);
    void ipc.updateSettings({ locale: nextLocale }).catch(() => {});
  };

  const handleQuickFillPrompt = (sample: string) => {
    startNewChiefChat(null, { prompt: sample });
  };

  const triggerNudge = () => setNudgeTick((n) => n + 1);
  const vw = window.innerWidth;
  const vh = window.innerHeight;

  // Mode 0: Lightweight centered Language Picker Welcome Card before Step 1.
  if (!languageChosen) {
    return (
      <div className="tour-layer">
        <div
          className="tour-shield is-fallback-scrim"
          style={{ top: 0, left: 0, width: vw, height: vh }}
        />
        <div className="tour-welcome-card" role="dialog" aria-modal="true">
          <div className="tour-welcome-brand">
            <img className="tour-welcome-logo" src={oneLogoUrl} alt="One" />
            <div>
              <h2 className="tour-welcome-title">{t("onboarding:tour.welcome.title")}</h2>
              <p className="tour-welcome-sub">{t("onboarding:tour.welcome.subtitle")}</p>
            </div>
          </div>

          <div className="tour-lang-cards" role="radiogroup" aria-label="Language">
            <button
              type="button"
              role="radio"
              aria-checked={currentLocale === "zh-CN"}
              className={`tour-lang-card ${currentLocale === "zh-CN" ? "is-selected" : ""}`}
              onClick={() => handleLocaleSwitch("zh-CN")}
            >
              <span className="tour-lang-card-main">简体中文</span>
              <span className="tour-lang-card-sub">Chinese (Simplified)</span>
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={currentLocale === "en-US"}
              className={`tour-lang-card ${currentLocale === "en-US" ? "is-selected" : ""}`}
              onClick={() => handleLocaleSwitch("en-US")}
            >
              <span className="tour-lang-card-main">English</span>
              <span className="tour-lang-card-sub">英文界面</span>
            </button>
          </div>

          <div className="tour-welcome-foot">
            <button
              type="button"
              className="btn btn-primary tour-welcome-start"
              onClick={() => setLanguageChosen(true)}
            >
              {t("onboarding:tour.welcome.startBtn")} →
            </button>
            <button
              type="button"
              className="tour-skip-link"
              onClick={() => completeTour(true)}
            >
              {t("onboarding:tour.skipGuideBtn")}
            </button>
          </div>
        </div>
      </div>
    );
  }

  // Mode A: In-Modal Section-by-Section Spotlight Sub-Tour (first-time AgentTemplateModal).
  if (anyModalOpen && activeSubSteps && activeSubStep) {
    const subPopPos = computePopoverPosition(
      targetRect,
      activeSubStep.preferSide,
      popoverHeight,
      SUB_POPOVER_WIDTH
    );
    const subCanNext = !activeSubStep.requireNonEmptyInput || subInputFilled;

    return (
      <div className="tour-layer is-modal-subtour">
        {targetRect && (
          <>
            <div
              className="tour-shield is-modal-subtour"
              style={{ top: 0, left: 0, width: vw, height: Math.max(0, targetRect.top) }}
              onClick={triggerNudge}
            />
            <div
              className="tour-shield is-modal-subtour"
              style={{
                top: targetRect.top + targetRect.height,
                left: 0,
                width: vw,
                height: Math.max(0, vh - (targetRect.top + targetRect.height)),
              }}
              onClick={triggerNudge}
            />
            <div
              className="tour-shield is-modal-subtour"
              style={{
                top: targetRect.top,
                left: 0,
                width: Math.max(0, targetRect.left),
                height: targetRect.height,
              }}
              onClick={triggerNudge}
            />
            <div
              className="tour-shield is-modal-subtour"
              style={{
                top: targetRect.top,
                left: targetRect.left + targetRect.width,
                width: Math.max(0, vw - (targetRect.left + targetRect.width)),
                height: targetRect.height,
              }}
              onClick={triggerNudge}
            />
            <div
              key={nudgeTick}
              className={`tour-spotlight-cutout is-modal-subtour ${nudgeTick > 0 ? "is-nudge" : ""}`}
              style={{
                top: targetRect.top,
                left: targetRect.left,
                width: targetRect.width,
                height: targetRect.height,
                borderRadius: activeSubStep.radius,
              }}
            />
          </>
        )}

        <div
          ref={popoverRef}
          className="tour-popover is-modal-subtour"
          role="dialog"
          aria-modal="false"
          style={{ top: subPopPos.top, left: subPopPos.left }}
        >
          <div className="tour-popover-top">
            <span className="tour-step-badge">
              {t("onboarding:tour.subStepCounter", {
                current: subStepIndex + 1,
                total: activeSubSteps.length,
              })}
            </span>
            <div className="tour-dots" aria-hidden="true">
              {activeSubSteps.map((s, idx) => (
                <span
                  key={s.key}
                  className={`tour-dot ${
                    idx === subStepIndex ? "is-active" : idx < subStepIndex ? "is-done" : ""
                  }`}
                />
              ))}
            </div>
          </div>

          <h3 className="tour-title">
            {t(`onboarding:tour.modalSubSteps.${activeSubStep.key}.title`)}
          </h3>
          <p className="tour-desc">
            {t(`onboarding:tour.modalSubSteps.${activeSubStep.key}.desc`)}
          </p>

          {activeSubStep.requireNonEmptyInput && !subInputFilled && (
            <div className="tour-status-chip">
              <span>○</span>
              <span>{t("onboarding:tour.subStepFillRequired")}</span>
            </div>
          )}

          <div className="tour-actions">
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              {subStepIndex > 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => setSubStepIndex((i) => Math.max(0, i - 1))}
                >
                  ← {t("onboarding:tour.prevBtn")}
                </button>
              )}
              <button
                type="button"
                className="tour-skip-link"
                onClick={() => setSubTourDismissed(true)}
              >
                {t("onboarding:tour.skipSubTourBtn")}
              </button>
            </div>
            {!activeSubStep.isSubmit && (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={!subCanNext}
                onClick={() =>
                  setSubStepIndex((i) => Math.min(activeSubSteps.length - 1, i + 1))
                }
              >
                {t("onboarding:tour.nextBtn")} →
              </button>
            )}
          </div>
        </div>
      </div>
    );
  }

  // Mode B: Modals (ProviderSetupModal, AcpAgentsModal, LocalModelsModal, AgentTemplateModal)
  // — non-blocking top pill + contextual side field guide card.
  if (anyModalOpen) {
    const rawGuideItems =
      step.id === "firstMessage"
        ? []
        : (t(`onboarding:tour.steps.${step.id}.modalGuideItems`, {
            returnObjects: true,
          }) as string[]);
    const guideTitle =
      step.id === "firstMessage" ? "" : t(`onboarding:tour.steps.${step.id}.modalGuideTitle`);
    const guideItems = Array.isArray(rawGuideItems)
      ? rawGuideItems
          .filter((entry) => typeof entry === "string" && entry.trim().length > 0)
          .map((entry) => {
            const sep = entry.indexOf("|");
            return sep >= 0
              ? { label: entry.slice(0, sep), text: entry.slice(sep + 1) }
              : { label: "", text: entry };
          })
      : [];
    const hasGuide = guideItems.length > 0;
    const sideCardWidth = 272;
    const rightSpace = modalRect ? vw - (modalRect.left + modalRect.width) : 0;
    const canDockRight = Boolean(modalRect && rightSpace >= sideCardWidth + 28);
    const sideTop = modalRect ? Math.max(16, Math.min(vh - 320, modalRect.top)) : 64;
    const sideLeft = modalRect ? modalRect.left + modalRect.width + 16 : vw - sideCardWidth - 16;
    const showGuideCard = canDockRight ? !modalGuideCollapsed : modalGuideCollapsed;

    return (
      <>
        <div className="tour-modal-pill" role="status">
          <span className="tour-modal-pill-dot" aria-hidden="true" />
          <span>{t(`onboarding:tour.steps.${step.id}.modalHint`)}</span>
          {hasGuide && (!canDockRight || !showGuideCard) && (
            <button
              type="button"
              className="tour-modal-pill-toggle"
              onClick={() => setModalGuideCollapsed((v) => !v)}
            >
              {showGuideCard
                ? t("onboarding:tour.guideToggleCollapse")
                : t("onboarding:tour.guideToggleExpand")}
            </button>
          )}
        </div>

        {hasGuide && showGuideCard && (
          <aside
            className={`tour-modal-guide ${canDockRight ? "" : "is-compact-top"}`}
            style={
              canDockRight ? { top: sideTop, left: sideLeft, width: sideCardWidth } : undefined
            }
          >
            <div className="tour-modal-guide-head">
              <span className="tour-modal-guide-title">{guideTitle}</span>
              <button
                type="button"
                className="tour-modal-guide-close"
                onClick={() => setModalGuideCollapsed((v) => !v)}
              >
                {t("onboarding:tour.guideToggleCollapse")}
              </button>
            </div>
            <ul className="tour-modal-guide-list">
              {guideItems.map((item) => (
                <li key={item.label} className="tour-modal-guide-item">
                  <strong>{item.label}</strong>
                  <span>{item.text}</span>
                </li>
              ))}
            </ul>
          </aside>
        )}
      </>
    );
  }

  // Mode C: Outer 5-step v4 In-App Spotlight Tour.
  const popPos = computePopoverPosition(targetRect, step.preferSide, popoverHeight);
  const adminProviderLabel =
    providers.find((p) => p.id === settings.default_admin_provider)?.label ||
    settings.default_admin_provider;
  const quickPrompts =
    step.id === "firstMessage"
      ? (t("onboarding:tour.steps.firstMessage.quickPrompts", {
          returnObjects: true,
        }) as string[])
      : [];

  let statusClass = "";
  let statusText = "";
  if (step.id === "cli") {
    statusClass = canNext ? "is-ok" : "";
    statusText = canNext
      ? t("onboarding:tour.steps.cli.readyStatus", { count: readyCliProviders.length })
      : t("onboarding:tour.steps.cli.pendingStatus");
  } else if (step.id === "admin") {
    if (activeDownload) {
      statusClass = "is-info";
      statusText = t("onboarding:tour.steps.admin.downloadingStatus", { percent: downloadPct });
    } else if (adminConfirmed) {
      statusClass = "is-ok";
      statusText = t("onboarding:tour.steps.admin.readyStatus", { provider: adminProviderLabel });
    } else {
      statusText = t("onboarding:tour.steps.admin.pendingStatus");
    }
  } else if (step.id === "friends") {
    statusClass = canNext ? "is-ok" : "";
    statusText = canNext
      ? t("onboarding:tour.steps.friends.readyStatus", { count: nonAdminAgents.length })
      : t("onboarding:tour.steps.friends.pendingStatus");
  } else if (step.id === "space") {
    statusClass = "is-ok";
    statusText =
      spaces.length > 1
        ? t("onboarding:tour.steps.space.multiStatus", {
            count: spaces.length,
            name: activeSpaceName,
          })
        : t("onboarding:tour.steps.space.defaultStatus", { name: activeSpaceName });
  }

  return (
    <div className="tour-layer">
      {targetRect ? (
        <>
          <div
            className="tour-shield"
            style={{ top: 0, left: 0, width: vw, height: Math.max(0, targetRect.top) }}
            onClick={triggerNudge}
          />
          <div
            className="tour-shield"
            style={{
              top: targetRect.top + targetRect.height,
              left: 0,
              width: vw,
              height: Math.max(0, vh - (targetRect.top + targetRect.height)),
            }}
            onClick={triggerNudge}
          />
          <div
            className="tour-shield"
            style={{
              top: targetRect.top,
              left: 0,
              width: Math.max(0, targetRect.left),
              height: targetRect.height,
            }}
            onClick={triggerNudge}
          />
          <div
            className="tour-shield"
            style={{
              top: targetRect.top,
              left: targetRect.left + targetRect.width,
              width: Math.max(0, vw - (targetRect.left + targetRect.width)),
              height: targetRect.height,
            }}
            onClick={triggerNudge}
          />
          <div
            key={nudgeTick}
            className={`tour-spotlight-cutout ${nudgeTick > 0 ? "is-nudge" : ""}`}
            style={{
              top: targetRect.top,
              left: targetRect.left,
              width: targetRect.width,
              height: targetRect.height,
              borderRadius: step.radius,
            }}
          />
        </>
      ) : (
        <div
          className="tour-shield is-fallback-scrim"
          style={{ top: 0, left: 0, width: vw, height: vh }}
          onClick={triggerNudge}
        />
      )}

      <div
        ref={popoverRef}
        className="tour-popover"
        role="dialog"
        aria-modal="false"
        style={{ top: popPos.top, left: popPos.left }}
      >
        <div className="tour-popover-top">
          <span className="tour-step-badge">
            {t("onboarding:tour.stepCounter", {
              current: stepIndex + 1,
              total: OUTER_TOUR_STEPS.length,
            })}
          </span>
          <div className="tour-top-right">
            <div className="tour-dots" aria-hidden="true">
              {OUTER_TOUR_STEPS.map((s, idx) => (
                <span
                  key={s.id}
                  className={`tour-dot ${
                    idx === stepIndex ? "is-active" : stepSatisfied[s.id] ? "is-done" : ""
                  }`}
                />
              ))}
            </div>
            <div className="tour-lang-switch" role="group" aria-label="Language">
              <button
                type="button"
                className={`tour-lang-btn ${currentLocale === "zh-CN" ? "active" : ""}`}
                onClick={() => handleLocaleSwitch("zh-CN")}
              >
                中
              </button>
              <button
                type="button"
                className={`tour-lang-btn ${currentLocale === "en-US" ? "active" : ""}`}
                onClick={() => handleLocaleSwitch("en-US")}
              >
                EN
              </button>
            </div>
          </div>
        </div>

        <h3 className="tour-title">{t(`onboarding:tour.steps.${step.id}.title`)}</h3>
        <p className="tour-desc">{t(`onboarding:tour.steps.${step.id}.desc`)}</p>

        {statusText && (
          <div className={`tour-status-chip ${statusClass}`}>
            <span>{statusClass === "is-ok" ? "✓" : statusClass === "is-info" ? "●" : "○"}</span>
            <span>{statusText}</span>
          </div>
        )}

        {step.id === "firstMessage" && quickPrompts.length > 0 && (
          <div className="tour-quick-list">
            <span className="tour-quick-label">
              {t("onboarding:tour.steps.firstMessage.quickPromptsLabel")}
            </span>
            {quickPrompts.map((sample) => (
              <button
                key={sample}
                type="button"
                className="tour-quick-btn"
                onClick={() => handleQuickFillPrompt(sample)}
              >
                {sample}
              </button>
            ))}
          </div>
        )}

        <div className="tour-actions">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            {stepIndex > 0 && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setStepIndex((i) => Math.max(0, i - 1))}
              >
                ← {t("onboarding:tour.prevBtn")}
              </button>
            )}
            {step.id !== "firstMessage" && (
              <button
                type="button"
                className="tour-skip-link"
                onClick={() => completeTour(true)}
              >
                {t("onboarding:tour.skipGuideBtn")}
              </button>
            )}
            {activeDownload && step.id !== "admin" && (
              <span className="tour-bg-dl-tag">
                {t("onboarding:tour.bgDownloadPill", { percent: downloadPct })}
              </span>
            )}
          </div>

          {step.id === "firstMessage" ? (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={() => completeTour(false)}
            >
              {t("onboarding:tour.finishGuideBtn")}
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={!canNext}
              onClick={() => void handleAdvanceStep()}
            >
              {t("onboarding:tour.nextBtn")} →
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
