import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import oneLogoUrl from "@/assets/one-logo.png";
import { useAppStore } from "@/app/store";
import {
  type BoxRect,
  computeModalSubPopoverPosition,
  computePopoverPosition,
  MODAL_SUB_TOURS,
  type ModalSubTourId,
  OUTER_TOUR_STEPS,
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
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const messages = useAppStore((s) => s.messages);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const activeModal = useAppStore((s) => s.activeModal);
  const setupProviderId = useAppStore((s) => s.setupProviderId);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const setComposerDraft = useAppStore((s) => s.setComposerDraft);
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
  const customProjects = useMemo(
    () => workspaces.filter((w) => !w.is_default),
    [workspaces]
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
      customProjects.length > 0 ||
      groupRooms.length > 0
    );
  });

  const [stepIndex, setStepIndex] = useState<number>(() => {
    if (readyCliProviders.length === 0) return 0;
    if (groupRooms.length > 0) return 5;
    if (customProjects.length > 0 && nonAdminAgents.length > 0) return 4;
    if (nonAdminAgents.length > 0) return 3;
    if (adminConfirmed || activeDownload) return 2;
    return 0;
  });

  const [targetRect, setTargetRect] = useState<BoxRect | null>(null);
  const [modalRect, setModalRect] = useState<BoxRect | null>(null);
  const [modalOpenInDom, setModalOpenInDom] = useState(false);
  const [modalGuideCollapsed, setModalGuideCollapsed] = useState(false);
  const [subStepIndex, setSubStepIndex] = useState(0);
  const [subInputFilled, setSubInputFilled] = useState(false);
  const [scrollLocked, setScrollLocked] = useState(false);
  const [nudgeTick, setNudgeTick] = useState(0);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const [popoverHeight, setPopoverHeight] = useState(210);
  const finishingRef = useRef(false);
  const prevProjectCountRef = useRef(customProjects.length);
  const prevGroupCountRef = useRef(groupRooms.length);

  const step = OUTER_TOUR_STEPS[stepIndex];
  const anyModalOpen = Boolean(activeModal || setupProviderId || modalOpenInDom);

  // Activate field-by-field spotlight inside first-time Agent, Workspace, and Group creation modals.
  const activeSubTourId: ModalSubTourId | null = useMemo(() => {
    if (
      step.id === "friends" &&
      activeModal?.type === "agent" &&
      !activeModal.existing &&
      nonAdminAgents.length === 0
    ) {
      return "agent";
    }
    if (
      step.id === "project" &&
      activeModal?.type === "workspace" &&
      !activeModal.existing &&
      customProjects.length === 0
    ) {
      return "workspace";
    }
    if (
      step.id === "group" &&
      activeModal?.type === "createGroup" &&
      groupRooms.length === 0
    ) {
      return "createGroup";
    }
    return null;
  }, [step.id, activeModal, nonAdminAgents.length, customProjects.length, groupRooms.length]);

  const activeSubSteps = activeSubTourId ? MODAL_SUB_TOURS[activeSubTourId] : null;
  const activeSubStep =
    activeSubSteps && subStepIndex < activeSubSteps.length ? activeSubSteps[subStepIndex] : null;

  // Reset sub-step index whenever a modal sub-tour opens or closes.
  useEffect(() => {
    setSubStepIndex(0);
    setSubInputFilled(false);
  }, [activeSubTourId]);

  // Listen for explicit Admin configuration events from LocalRuntimeCard & AdminOnboardingModal.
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

  // Detect any modal overlay (including local-state modals like AcpAgentsModal) and track its card box.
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

  // Automatically navigate to the required tab, expand Settings card, and select newly created group.
  useEffect(() => {
    if (!languageChosen) return;
    if (tab !== step.tab) {
      setTab(step.tab);
    }
    if (step.expandSettingsSection) {
      const section = step.expandSettingsSection;
      if (section === "providers" || section === "localRuntime") {
        useAppStore.getState().openTeamCliAccess();
        if (section === "localRuntime") {
          void refreshLocalRuntime(false);
        }
        return;
      }
      const fire = () =>
        window.dispatchEvent(new CustomEvent("one:tour-expand-settings", { detail: section }));
      fire();
      const timer = window.setTimeout(fire, 80);
      return () => window.clearTimeout(timer);
    }
    if (step.id === "firstMessage" && groupRooms.length > 0) {
      const isActiveGroup = groupRooms.some((r) => r.id === activeRoomId);
      if (!isActiveGroup) {
        void selectRoom(groupRooms[0].id);
      }
    }
  }, [
    languageChosen,
    step.tab,
    step.expandSettingsSection,
    step.id,
    tab,
    setTab,
    refreshLocalRuntime,
    groupRooms,
    activeRoomId,
    selectRoom,
  ]);

  // Track required text input inside modal sub-steps & auto-focus it when entering the field.
  useEffect(() => {
    if (!activeSubStep) {
      setSubInputFilled(false);
      return;
    }
    const checkInput = () => {
      if (!activeSubStep.requireNonEmptyInput) {
        setSubInputFilled(true);
        return;
      }
      const container = document.querySelector(`[data-tour="${activeSubStep.target}"]`);
      const input = container?.querySelector("input, textarea");
      const val =
        input instanceof HTMLInputElement || input instanceof HTMLTextAreaElement
          ? input.value.trim()
          : "";
      setSubInputFilled(val.length > 0);
    };

    checkInput();
    const focusTimer = window.setTimeout(() => {
      const container = document.querySelector(`[data-tour="${activeSubStep.target}"]`);
      if (container instanceof HTMLElement) {
        container.scrollIntoView({ behavior: "auto", block: "nearest" });
        if (activeSubStep.requireNonEmptyInput) {
          const input = container.querySelector<HTMLInputElement>("input");
          input?.focus();
        }
      }
      checkInput();
      window.requestAnimationFrame(() => window.dispatchEvent(new Event("resize")));
    }, 60);

    document.addEventListener("input", checkInput, true);
    document.addEventListener("change", checkInput, true);
    return () => {
      window.clearTimeout(focusTimer);
      document.removeEventListener("input", checkInput, true);
      document.removeEventListener("change", checkInput, true);
    };
  }, [activeSubStep]);

  // Position the highlighted outer target into view on step change, then lock CSS overflow.
  useEffect(() => {
    if (!languageChosen || anyModalOpen) return;
    setScrollLocked(false);
    const timer = window.setTimeout(() => {
      const el = document.querySelector(`[data-tour="${step.target}"]`);
      if (el instanceof HTMLElement) {
        const elHeight = el.getBoundingClientRect().height;
        el.scrollIntoView({
          behavior: "auto",
          block: elHeight > window.innerHeight - 80 ? "start" : "center",
        });
      }
      setScrollLocked(true);
      window.requestAnimationFrame(() => window.dispatchEvent(new Event("resize")));
    }, 110);
    return () => window.clearTimeout(timer);
  }, [languageChosen, step.target, tab, anyModalOpen]);

  // Enforce strict scroll lock while welcome card or outer spotlight is visible (released for modals).
  useEffect(() => {
    const lockOuter = !anyModalOpen;
    document.body.classList.toggle("tour-scroll-locked", (!languageChosen || scrollLocked) && lockOuter);
    if (!lockOuter) {
      return () => {
        document.body.classList.remove("tour-scroll-locked");
      };
    }

    const isAllowedScrollable = (target: EventTarget | null): boolean => {
      if (!(target instanceof Element)) return false;
      return Boolean(target.closest("textarea, .ui-select-menu, .tour-popover"));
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

  // Auto-advance single-action steps once the user creates their first project or first group.
  useEffect(() => {
    const prev = prevProjectCountRef.current;
    prevProjectCountRef.current = customProjects.length;
    if (step.id === "project" && prev === 0 && customProjects.length > 0) {
      setStepIndex(4);
    }
  }, [customProjects.length, step.id]);

  useEffect(() => {
    const prev = prevGroupCountRef.current;
    prevGroupCountRef.current = groupRooms.length;
    if (step.id === "group" && prev === 0 && groupRooms.length > 0) {
      setStepIndex(5);
    }
  }, [groupRooms.length, step.id]);

  // Complete onboarding the instant the user sends their first message in the newly created group.
  useEffect(() => {
    if (step.id !== "firstMessage" || finishingRef.current) return;
    const activeGroup = groupRooms.find((r) => r.id === activeRoomId);
    if (!activeGroup) return;
    const hasUserMessage = messages.some(
      (m) => m.room_id === activeGroup.id && m.sender_type === "user"
    );
    if (!hasUserMessage) return;

    finishingRef.current = true;
    void ipc
      .completeAdminOnboarding()
      .then(() => {
        toast(t("onboarding:tour.completedToast"));
      })
      .catch(() => {
        finishingRef.current = false;
      });
  }, [step.id, groupRooms, activeRoomId, messages, toast, t]);

  // Continuously measure whichever spotlight target is active (outer step OR in-modal sub-step).
  const activeTargetSelector = activeSubStep
    ? `[data-tour="${activeSubStep.target}"]`
    : `[data-tour="${step.target}"]`;
  const activeTargetPadding = activeSubStep ? activeSubStep.padding : step.padding;

  const measureTarget = useCallback(() => {
    setTargetRect(measureElementRect(activeTargetSelector, activeTargetPadding));
  }, [activeTargetSelector, activeTargetPadding]);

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
    admin: adminConfirmed || activeDownload,
    friends: nonAdminAgents.length > 0,
    project: customProjects.length > 0,
    group: groupRooms.length > 0,
    firstMessage: false,
  };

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
    setComposerDraft(sample);
    const textarea = document.querySelector<HTMLTextAreaElement>(
      '[data-tour="chat-composer"] textarea'
    );
    textarea?.focus();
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
          </div>
        </div>
      </div>
    );
  }

  // Mode A: In-Modal Field-by-Field Spotlight Sub-Tour (first Agent / Workspace / Group modal).
  if (anyModalOpen && activeSubSteps && activeSubStep) {
    const subPopPos = computeModalSubPopoverPosition(targetRect, modalRect, popoverHeight);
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
                  className={`tour-dot ${idx === subStepIndex ? "is-active" : idx < subStepIndex ? "is-done" : ""}`}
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
            <div>
              {subStepIndex > 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => setSubStepIndex((i) => Math.max(0, i - 1))}
                >
                  ← {t("onboarding:tour.prevBtn")}
                </button>
              )}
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

  // Mode B: Other modals (ProviderSetupModal, AcpAgentsModal, AdminOnboardingModal, or 2nd+ friend)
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
            style={canDockRight ? { top: sideTop, left: sideLeft, width: sideCardWidth } : undefined}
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

  // Mode C: Outer 6-step In-App Spotlight Tour.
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
  } else if (step.id === "project") {
    statusClass = canNext ? "is-ok" : "";
    statusText = canNext
      ? t("onboarding:tour.steps.project.readyStatus", { name: customProjects[0]?.name || "" })
      : t("onboarding:tour.steps.project.pendingStatus");
  } else if (step.id === "group") {
    statusClass = canNext ? "is-ok" : "";
    statusText = canNext
      ? t("onboarding:tour.steps.group.readyStatus", { name: groupRooms[0]?.name || "" })
      : t("onboarding:tour.steps.group.pendingStatus");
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
                  className={`tour-dot ${idx === stepIndex ? "is-active" : stepSatisfied[s.id] ? "is-done" : ""}`}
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
            {activeDownload && step.id !== "admin" && (
              <span className="tour-bg-dl-tag">
                {t("onboarding:tour.bgDownloadPill", { percent: downloadPct })}
              </span>
            )}
          </div>

          {step.id !== "firstMessage" && (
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
