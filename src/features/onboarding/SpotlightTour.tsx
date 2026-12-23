import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { applyLocale } from "@/i18n";
import { ipc } from "@/shared/api/ipcClient";
import type { NavTab } from "@/shared/types/domain";
import { isDownloadActive } from "@/shared/ui/RuntimeProgressBar";

type TourStepId = "cli" | "admin" | "friends" | "project" | "group" | "firstMessage";

interface TourStepConfig {
  id: TourStepId;
  tab: NavTab;
  target: string;
  expandSettingsSection?: "providers" | "localRuntime";
  padding: number;
  preferSide: "right" | "top" | "smart";
}

const TOUR_STEPS: readonly TourStepConfig[] = [
  {
    id: "cli",
    tab: "settings",
    target: "settings-providers",
    expandSettingsSection: "providers",
    padding: 8,
    preferSide: "smart",
  },
  {
    id: "admin",
    tab: "settings",
    target: "settings-local-runtime",
    expandSettingsSection: "localRuntime",
    padding: 8,
    preferSide: "smart",
  },
  {
    id: "friends",
    tab: "contacts",
    target: "add-friend-btn",
    padding: 6,
    preferSide: "right",
  },
  {
    id: "project",
    tab: "messages",
    target: "new-project-btn",
    padding: 6,
    preferSide: "right",
  },
  {
    id: "group",
    tab: "messages",
    target: "new-group-btn",
    padding: 6,
    preferSide: "right",
  },
  {
    id: "firstMessage",
    tab: "messages",
    target: "chat-composer",
    padding: 6,
    preferSide: "top",
  },
];

interface BoxRect {
  top: number;
  left: number;
  width: number;
  height: number;
}

const POPOVER_WIDTH = 308;
const VIEWPORT_MARGIN = 16;

function computePopoverPosition(
  rect: BoxRect | null,
  preferSide: TourStepConfig["preferSide"],
  popoverHeight: number
): { top: number; left: number } {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const popW = Math.min(POPOVER_WIDTH, vw - VIEWPORT_MARGIN * 2);
  const popH = Math.max(160, popoverHeight || 220);

  if (!rect) {
    return {
      top: Math.max(VIEWPORT_MARGIN, Math.round((vh - popH) / 2)),
      left: Math.max(VIEWPORT_MARGIN, Math.round((vw - popW) / 2)),
    };
  }

  const clampTop = (t: number) => Math.max(VIEWPORT_MARGIN, Math.min(vh - popH - VIEWPORT_MARGIN, t));
  const clampLeft = (l: number) => Math.max(VIEWPORT_MARGIN, Math.min(vw - popW - VIEWPORT_MARGIN, l));

  if (preferSide === "right") {
    const rightSpace = vw - (rect.left + rect.width);
    if (rightSpace >= popW + 24) {
      return {
        left: rect.left + rect.width + 16,
        top: clampTop(rect.top - 8),
      };
    }
    return {
      left: clampLeft(rect.left),
      top: clampTop(rect.top + rect.height + 14),
    };
  }

  if (preferSide === "top") {
    return {
      left: clampLeft(rect.left + rect.width / 2 - popW / 2),
      top: clampTop(rect.top - popH - 16),
    };
  }

  // Smart placement for large Settings sections: prefer above or below when ample space exists,
  // otherwise dock cleanly at bottom-right so the entire highlighted card remains interactive.
  const spaceAbove = rect.top - VIEWPORT_MARGIN;
  const spaceBelow = vh - (rect.top + rect.height) - VIEWPORT_MARGIN;
  if (spaceBelow >= popH + 14) {
    return {
      left: clampLeft(rect.left + rect.width - popW),
      top: rect.top + rect.height + 14,
    };
  }
  if (spaceAbove >= popH + 14) {
    return {
      left: clampLeft(rect.left + rect.width - popW),
      top: rect.top - popH - 14,
    };
  }
  return {
    left: vw - popW - 22,
    top: vh - popH - 22,
  };
}

export const SpotlightTour: React.FC = () => {
  const { t } = useTranslation(["onboarding", "common"]);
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

  // Start a brand-new user on Step 1; resume at the first incomplete step if interrupted mid-tour.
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
  const [scrollLocked, setScrollLocked] = useState(false);
  const [nudgeTick, setNudgeTick] = useState(0);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const [popoverHeight, setPopoverHeight] = useState(230);
  const finishingRef = useRef(false);
  const prevProjectCountRef = useRef(customProjects.length);
  const prevGroupCountRef = useRef(groupRooms.length);

  const step = TOUR_STEPS[stepIndex];
  const anyModalOpen = Boolean(activeModal || setupProviderId || modalOpenInDom);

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
    if (tab !== step.tab) {
      setTab(step.tab);
    }
    if (step.expandSettingsSection) {
      const section = step.expandSettingsSection;
      const fire = () =>
        window.dispatchEvent(new CustomEvent("one:tour-expand-settings", { detail: section }));
      fire();
      const timer = window.setTimeout(fire, 80);
      if (section === "localRuntime") {
        void refreshLocalRuntime(false);
      }
      return () => window.clearTimeout(timer);
    }
    if (step.id === "firstMessage" && groupRooms.length > 0) {
      const isActiveGroup = groupRooms.some((r) => r.id === activeRoomId);
      if (!isActiveGroup) {
        void selectRoom(groupRooms[0].id);
      }
    }
  }, [step.tab, step.expandSettingsSection, step.id, tab, setTab, refreshLocalRuntime, groupRooms, activeRoomId, selectRoom]);

  // Position the highlighted target cleanly into view on step change, then lock CSS overflow
  // once positioned so trackpad/mouse wheel cannot drift the highlighted element away.
  useEffect(() => {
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
  }, [step.target, tab]);

  // Enforce strict scroll lock while spotlight is visible (released whenever a modal is open).
  useEffect(() => {
    document.body.classList.toggle("tour-scroll-locked", scrollLocked && !anyModalOpen);
    if (anyModalOpen) {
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
  }, [scrollLocked, anyModalOpen]);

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

  // Measure highlighted target element continuously (handles resize, scroll, collapse/expand).
  const measureTarget = useCallback(() => {
    const el = document.querySelector(`[data-tour="${step.target}"]`);
    if (!(el instanceof HTMLElement)) {
      setTargetRect(null);
      return;
    }
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) {
      setTargetRect(null);
      return;
    }
    const pad = step.padding;
    const vh = window.innerHeight;
    const vw = window.innerWidth;
    const top = Math.max(8, r.top - pad);
    const left = Math.max(8, r.left - pad);
    const bottom = Math.min(vh - 8, r.bottom + pad);
    const right = Math.min(vw - 8, r.right + pad);
    if (bottom <= top || right <= left) {
      setTargetRect(null);
      return;
    }
    setTargetRect({
      top,
      left,
      width: right - left,
      height: bottom - top,
    });
  }, [step.target, step.padding]);

  useEffect(() => {
    let rafId = 0;
    const schedule = () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(measureTarget);
    };

    schedule();
    const timer = window.setTimeout(schedule, 140);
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
  }, [measureTarget, tab, anyModalOpen]);

  useEffect(() => {
    const el = popoverRef.current;
    if (!el) return;
    const updateHeight = () => setPopoverHeight(el.getBoundingClientRect().height);
    updateHeight();
    const ro = new ResizeObserver(updateHeight);
    ro.observe(el);
    return () => ro.disconnect();
  }, [stepIndex, anyModalOpen, readyCliProviders.length, nonAdminAgents.length, activeDownload]);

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
    if (stepIndex < TOUR_STEPS.length - 1) {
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
  const currentLocale = (settings.locale || "zh-CN").startsWith("en") ? "en-US" : "zh-CN";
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

  // While a real modal is open (ProviderSetupModal, AdminOnboardingModal, AgentModal, etc.),
  // hide the spotlight shield so the modal is 100% unobstructed, and display a helpful side
  // field-guide card right beside the modal (falling back to a compact top pill on narrow screens).
  if (anyModalOpen) {
    const rawGuideItems =
      step.id === "firstMessage"
        ? []
        : (t(`onboarding:tour.steps.${step.id}.modalGuideItems`, {
            returnObjects: true,
          }) as string[]);
    const guideTitle =
      step.id === "firstMessage"
        ? ""
        : t(`onboarding:tour.steps.${step.id}.modalGuideTitle`);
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
    const vwNow = window.innerWidth;
    const vhNow = window.innerHeight;
    const sideCardWidth = 272;
    const rightSpace = modalRect ? vwNow - (modalRect.left + modalRect.width) : 0;
    const canDockRight = Boolean(modalRect && rightSpace >= sideCardWidth + 28);
    const sideTop = modalRect
      ? Math.max(16, Math.min(vhNow - 320, modalRect.top))
      : 64;
    const sideLeft = modalRect ? modalRect.left + modalRect.width + 16 : vwNow - sideCardWidth - 16;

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

  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const popPos = computePopoverPosition(targetRect, step.preferSide, popoverHeight);
  const triggerNudge = () => setNudgeTick((n) => n + 1);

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
      {/* 4-panel translucent shield framing the clickable spotlight hole */}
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
            className={`tour-spotlight-ring ${nudgeTick > 0 ? "is-nudge" : ""}`}
            style={{
              top: targetRect.top,
              left: targetRect.left,
              width: targetRect.width,
              height: targetRect.height,
            }}
          />
        </>
      ) : (
        <div
          className="tour-shield"
          style={{ top: 0, left: 0, width: vw, height: vh }}
          onClick={triggerNudge}
        />
      )}

      {/* Floating Coachmark Popover */}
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
              total: TOUR_STEPS.length,
            })}
          </span>
          <div className="tour-top-right">
            <div className="tour-dots" aria-hidden="true">
              {TOUR_STEPS.map((s, idx) => (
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
