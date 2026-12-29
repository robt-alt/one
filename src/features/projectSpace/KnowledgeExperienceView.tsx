import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AdoptMemoryToSkillModal } from "@/features/projectSpace/AdoptMemoryToSkillModal";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import type {
  AutoDistillExperienceMode,
  Memory,
  MemoryReviewAction,
} from "@/shared/types/domain";
import {
  ArrowUpRightIcon,
  CheckIcon,
  ChevronDownIcon,
  PlusIcon,
  ShieldCheckIcon,
  SidebarToggleIcon,
} from "@/shared/ui/Icons";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";
import { formatTimestamp } from "@/shared/utils/formatters";

type ExpFilter = "pending" | "agent" | "project" | "global" | "all";

export interface KnowledgeExperienceViewProps {
  /** True when rendered inside the unified KnowledgeHubView shell with left 248px sidebar. */
  embedded?: boolean;
  sidebarCollapsed?: boolean;
  externalQuery?: string;
  onExpandSidebar?: () => void;
}

const AVATAR_TONES = [
  { bg: "#EEF4FF", fg: "#1D4ED8" },
  { bg: "#FCE7F3", fg: "#BE185D" },
  { bg: "#EDE9FE", fg: "#6D28D9" },
  { bg: "#ECFDF5", fg: "#15803D" },
  { bg: "#FEF3C7", fg: "#B45309" },
];

function toneForKey(key: string) {
  let hash = 0;
  for (let i = 0; i < key.length; i++) {
    hash = (hash * 31 + key.charCodeAt(i)) | 0;
  }
  return AVATAR_TONES[Math.abs(hash) % AVATAR_TONES.length];
}

/**
 * 06-C · Agent Experience Library & Review Stage (1:1 Penpot alignment):
 * Clean 54px segmented filter header, 840px centered editorial stream,
 * privacy boundary banner, hero + compact review cards with content diff preview,
 * and minimal hairline verified-experience rows with Agent dropdown filter.
 */
export const KnowledgeExperienceView: React.FC<KnowledgeExperienceViewProps> = ({
  embedded = false,
  sidebarCollapsed = false,
  externalQuery = "",
  onExpandSidebar,
}) => {
  const { t } = useTranslation(["projectSpace", "vault", "common"]);
  const memories = useAppStore((s) => s.memories);
  const skills = useAppStore((s) => s.skills);
  const settings = useAppStore((s) => s.settings);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const rooms = useAppStore((s) => s.rooms);
  const rootFilter = useAppStore((s) => s.knowledgeExpRootFilter);

  const setKnowledgeSubView = useAppStore((s) => s.setKnowledgeSubView);
  const openModal = useAppStore((s) => s.openModal);
  const setTab = useAppStore((s) => s.setTab);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const toast = useAppStore((s) => s.toast);

  const pendingList = useMemo(
    () =>
      memories
        .filter((m) => m.status === "pending")
        .sort((a, b) => b.updated_at - a.updated_at),
    [memories]
  );

  const approvedList = useMemo(
    () =>
      memories
        .filter((m) => m.status === "approved")
        .sort((a, b) => b.updated_at - a.updated_at),
    [memories]
  );

  const [filter, setFilter] = useState<ExpFilter>(() =>
    pendingList.length > 0 && !rootFilter ? "pending" : rootFilter ? "project" : "all"
  );
  const [agentFilterId, setAgentFilterId] = useState<string>("all");
  const [agentMenuOpen, setAgentMenuOpen] = useState(false);
  const [expandedPendingId, setExpandedPendingId] = useState<string | null>(null);
  const [skillModalMem, setSkillModalMem] = useState<Memory | null>(null);
  const [savingDistillMode, setSavingDistillMode] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);

  const autoDistillMode: AutoDistillExperienceMode =
    settings.auto_distill_experience_mode === "review" ||
    settings.auto_distill_experience_mode === "auto_save"
      ? settings.auto_distill_experience_mode
      : "off";

  const handleChangeAutoDistillMode = async (mode: AutoDistillExperienceMode) => {
    if (savingDistillMode || mode === autoDistillMode) return;
    setSavingDistillMode(true);
    try {
      await ipc.updateSettings({ auto_distill_experience_mode: mode });
      toast(
        mode === "off"
          ? t("projectSpace:hub.expDistillToastOff")
          : mode === "review"
            ? t("projectSpace:hub.expDistillToastReview")
            : t("projectSpace:hub.expDistillToastAutoSave")
      );
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingDistillMode(false);
    }
  };

  const agentMenuRef = useRef<HTMLDivElement>(null);
  const closeAgentMenu = useCallback(() => setAgentMenuOpen(false), []);
  useDismissibleLayer(agentMenuRef, agentMenuOpen, closeAgentMenu);

  const rootById = useMemo(
    () => new Map(workspaces.filter((w) => !w.parent_id).map((w) => [w.id, w.name])),
    [workspaces]
  );
  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);
  const roomById = useMemo(() => new Map(rooms.map((r) => [r.id, r.name])), [rooms]);

  const q = externalQuery.trim().toLowerCase();

  const matchesQuery = useCallback(
    (m: Memory) => {
      if (!q) return true;
      return (
        m.title.toLowerCase().includes(q) ||
        m.content.toLowerCase().includes(q) ||
        m.tags.some((tg) => tg.toLowerCase().includes(q))
      );
    },
    [q]
  );

  const visiblePending = useMemo(() => {
    if (filter !== "pending" && filter !== "all") return [];
    return pendingList.filter(matchesQuery);
  }, [filter, pendingList, matchesQuery]);

  const visibleApproved = useMemo(() => {
    let base = approvedList.filter(matchesQuery);
    if (filter === "project" || filter === "global" || filter === "agent") {
      base = base.filter((m) => m.scope === filter);
    }
    if (rootFilter && filter === "project") {
      base = base.filter((m) => m.root_workspace_id === rootFilter);
    }
    if (agentFilterId !== "all") {
      base = base.filter((m) => m.agent_id === agentFilterId);
    }
    return base;
  }, [approvedList, matchesQuery, filter, rootFilter, agentFilterId]);

  const filterAgents = useMemo(() => {
    const ids = new Set<string>();
    for (const m of approvedList) {
      if (m.agent_id) ids.add(m.agent_id);
    }
    return Array.from(ids)
      .map((id) => ({ id, name: agentById.get(id)?.name || id }))
      .sort((a, b) => a.name.localeCompare(b.name));
  }, [approvedList, agentById]);

  const handleReview = async (
    mem: Memory,
    action: MemoryReviewAction,
    targetRootId?: string | null
  ) => {
    if (busyId) return;
    setBusyId(mem.id);
    try {
      await ipc.reviewMemory(mem.id, action, targetRootId);
      if (action === "approve_agent") {
        toast(
          t("vault:memories.approvedAgentToast", {
            name: (mem.agent_id && agentById.get(mem.agent_id)?.name) || "",
          })
        );
      } else if (action === "approve_project") {
        toast(t("vault:memories.approvedProjectToast"));
      } else if (action === "approve_global") {
        toast(t("vault:memories.approvedGlobalToast"));
      } else {
        toast(t("vault:memories.dismissedToast"));
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleToggleEnabled = async (mem: Memory, enabled: boolean) => {
    if (busyId) return;
    setBusyId(mem.id);
    try {
      await ipc.updateMemory(mem.id, { enabled });
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = (mem: Memory) => {
    openModal({
      type: "confirm",
      title: t("common:actions.delete"),
      message: t("projectSpace:knowledgeHub.expDeleteConfirm", { title: mem.title }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        try {
          await ipc.deleteMemory(mem.id);
        } catch (e) {
          toast((e as Error).message);
        }
      },
    });
  };

  const resolveOwnerName = (mem: Memory): string => {
    if (mem.agent_id) {
      const ag = agentById.get(mem.agent_id);
      if (ag) return ag.name;
    }
    if (mem.scope === "project" && mem.root_workspace_id) {
      return rootById.get(mem.root_workspace_id) || t("projectSpace:knowledgeHub.expScopeProject");
    }
    return t("projectSpace:knowledgeHub.expScopeGlobal");
  };

  const resolveScopeBadge = (mem: Memory): string => {
    if (mem.scope === "agent") return t("projectSpace:knowledgeHub.expScopeAgent");
    if (mem.scope === "project") {
      return (
        (mem.root_workspace_id && rootById.get(mem.root_workspace_id)) ||
        t("projectSpace:knowledgeHub.expScopeProject")
      );
    }
    return t("projectSpace:knowledgeHub.expScopeGlobal");
  };

  const selectedAgentLabel =
    agentFilterId === "all"
      ? t("projectSpace:hub.expFilterByAgent")
      : agentById.get(agentFilterId)?.name || agentFilterId;

  return (
    <div className="kb-exp-view">
      {/* 54px Penpot 06-C Header */}
      <header className="kb-stage-header" data-tauri-drag-region>
        <div className="kb-stage-header-left">
          {embedded && sidebarCollapsed && onExpandSidebar && (
            <button
              type="button"
              className="kb-expand-sb-btn"
              title={t("common:shell.expandSidebar")}
              aria-label={t("common:shell.expandSidebar")}
              onClick={onExpandSidebar}
            >
              <SidebarToggleIcon size={14} />
            </button>
          )}
          {!embedded && (
            <button
              type="button"
              className="kb-ctrl-btn"
              onClick={() => setKnowledgeSubView("docs", null)}
            >
              ← {t("projectSpace:knowledgeHub.tabDocs")}
            </button>
          )}
          <h2 className="kb-exp-head-title">
            {t("projectSpace:knowledgeHub.tabExperiences")}
          </h2>
          <span className="kb-exp-head-stats">
            {t("projectSpace:hub.expHeaderStats", {
              approved: approvedList.length,
              pending: pendingList.length,
            })}
          </span>
        </div>

        <div className="kb-stage-header-right">
          <div className="kb-exp-seg-group" role="tablist">
            {(
              [
                [
                  "pending",
                  pendingList.length > 0
                    ? t("projectSpace:hub.expSegPendingCount", { count: pendingList.length })
                    : t("projectSpace:hub.expSegPending"),
                ],
                ["agent", t("projectSpace:hub.expSegAgent")],
                ["project", t("projectSpace:hub.expSegProject")],
                ["global", t("projectSpace:hub.expSegGlobal")],
                ["all", t("projectSpace:categories.all")],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={filter === id}
                className={`kb-exp-seg-pill ${filter === id ? "is-active" : ""}`}
                onClick={() => setFilter(id)}
              >
                {label}
              </button>
            ))}
          </div>

          <button
            type="button"
            className="kb-ctrl-btn"
            onClick={() =>
              openModal({
                type: "memory",
                existing: null,
                prefill: rootFilter
                  ? { scope: "project", root_workspace_id: rootFilter }
                  : undefined,
              })
            }
          >
            <PlusIcon size={12.5} />
            <span>{t("projectSpace:knowledgeHub.expNewBtn")}</span>
          </button>
        </div>
      </header>

      {/* Centered 840px Editorial Experience Stream */}
      <div className="kb-exp-scroll">
        <div className="kb-exp-stream">
          {/* Privacy Boundary Guard Strip (Penpot 06-C) */}
          <div className="kb-exp-privacy-strip">
            <ShieldCheckIcon size={15} className="kb-exp-privacy-ico" />
            <span>{t("projectSpace:hub.expPrivacyBanner")}</span>
          </div>

          {/* Post-Rework Auto-Distillation 3-Mode Control */}
          <div className="kb-exp-policy-bar">
            <div className="kb-exp-policy-info">
              <div className="kb-exp-policy-title">
                {t("projectSpace:hub.expDistillPolicyTitle")}
              </div>
              <div className="kb-exp-policy-desc">
                {autoDistillMode === "off"
                  ? t("projectSpace:hub.expDistillDescOff")
                  : autoDistillMode === "review"
                    ? t("projectSpace:hub.expDistillDescReview")
                    : t("projectSpace:hub.expDistillDescAutoSave")}
              </div>
            </div>
            <div className="kb-exp-seg-group" role="radiogroup" aria-label={t("projectSpace:hub.expDistillPolicyTitle")}>
              {(
                [
                  ["off", t("projectSpace:hub.expDistillModeOff")],
                  ["review", t("projectSpace:hub.expDistillModeReview")],
                  ["auto_save", t("projectSpace:hub.expDistillModeAutoSave")],
                ] as const
              ).map(([modeId, label]) => (
                <button
                  key={modeId}
                  type="button"
                  role="radio"
                  aria-checked={autoDistillMode === modeId}
                  disabled={savingDistillMode}
                  className={`kb-exp-seg-pill ${autoDistillMode === modeId ? "is-active" : ""}`}
                  onClick={() => void handleChangeAutoDistillMode(modeId)}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {/* Pending Candidate Cards */}
          {visiblePending.length > 0 && (
            <section className="kb-exp-pending-list">
              {visiblePending.map((mem, idx) => {
                const ownerName = resolveOwnerName(mem);
                const tone = toneForKey(ownerName);
                const ref = mem.evidence_refs[mem.evidence_refs.length - 1];
                const srcRoomId = ref?.room_id || mem.source_room_id || "";
                const srcMsgId = ref?.msg_id ?? mem.source_msg_id ?? null;
                const srcRoomName =
                  ref?.room_name || (srcRoomId ? roomById.get(srcRoomId) : "") || "";
                const isBusy = busyId === mem.id;
                const isHero = idx === 0 || expandedPendingId === mem.id;
                const contentLines = mem.content
                  .split(/\r?\n/)
                  .map((l) => l.trim())
                  .filter(Boolean);

                if (!isHero) {
                  return (
                    <article key={mem.id} className="kb-exp-compact-card">
                      <div className="kb-exp-card-top">
                        <div className="kb-exp-owner-group">
                          <span
                            className="kb-exp-avatar"
                            style={{ background: tone.bg, color: tone.fg }}
                          >
                            {ownerName.slice(0, 1)}
                          </span>
                          <span className="kb-exp-owner-name">{ownerName}</span>
                          <span className="kb-exp-source-pill">{resolveScopeBadge(mem)}</span>
                          <span className="kb-exp-origin-text">
                            {srcRoomName
                              ? t("projectSpace:hub.expFromSourceTime", {
                                  source: srcRoomName,
                                  time: formatTimestamp(mem.updated_at),
                                })
                              : formatTimestamp(mem.updated_at)}
                          </span>
                        </div>
                      </div>

                      <h3 className="kb-exp-compact-title">{mem.title}</h3>
                      <p className="kb-exp-compact-summary">{mem.content}</p>

                      <div className="kb-exp-compact-foot">
                        <span className="kb-exp-faint-note">
                          {mem.tags.length > 0
                            ? mem.tags.map((tg) => `#${tg}`).join(" ")
                            : t("projectSpace:hub.expReusableHint")}
                        </span>
                        <div className="kb-exp-compact-actions">
                          <button
                            type="button"
                            className="kb-exp-text-btn"
                            onClick={() => setExpandedPendingId(mem.id)}
                          >
                            {t("projectSpace:hub.expInspectDetail")}
                          </button>
                          <button
                            type="button"
                            className="kb-exp-text-btn"
                            disabled={isBusy}
                            onClick={() => setSkillModalMem(mem)}
                          >
                            {t("projectSpace:hub.expWriteSkillBtn")}
                          </button>
                          <button
                            type="button"
                            className="kb-exp-brand-btn"
                            disabled={isBusy}
                            onClick={() =>
                              void handleReview(
                                mem,
                                mem.agent_id
                                  ? "approve_agent"
                                  : mem.root_workspace_id
                                    ? "approve_project"
                                    : "approve_global",
                                mem.root_workspace_id || undefined
                              )
                            }
                          >
                            {t("projectSpace:hub.expAdoptShort")} ›
                          </button>
                        </div>
                      </div>
                    </article>
                  );
                }

                return (
                  <article key={mem.id} className="kb-exp-hero-card">
                    <div className="kb-exp-card-top">
                      <div className="kb-exp-owner-group">
                        <span
                          className="kb-exp-avatar is-lg"
                          style={{ background: tone.bg, color: tone.fg }}
                        >
                          {ownerName.slice(0, 1)}
                        </span>
                        <span className="kb-exp-owner-name is-lg">{ownerName}</span>
                        <span className="kb-exp-source-pill is-blue">
                          {resolveScopeBadge(mem)}
                        </span>
                        {srcRoomId && srcMsgId && srcMsgId > 0 ? (
                          <button
                            type="button"
                            className="kb-exp-origin-link"
                            onClick={() => {
                              setTab("messages");
                              void jumpToMessage(srcRoomId, srcMsgId);
                            }}
                          >
                            <span>
                              {t("projectSpace:hub.expFromSourceTime", {
                                source: srcRoomName || srcRoomId,
                                time: formatTimestamp(mem.updated_at),
                              })}
                            </span>
                            <ArrowUpRightIcon size={11} />
                          </button>
                        ) : (
                          <span className="kb-exp-origin-text">
                            {formatTimestamp(mem.updated_at)}
                          </span>
                        )}
                      </div>

                      <span className="kb-exp-sanitized-ok">
                        <span className="kb-rev-check-dot is-sm" aria-hidden="true">
                          <CheckIcon size={9} />
                        </span>
                        <span>{t("projectSpace:hub.expSanitizedPassed")}</span>
                      </span>
                    </div>

                    <h3 className="kb-exp-hero-title">{mem.title}</h3>
                    {ref?.snippet && (
                      <p className="kb-exp-hero-origin">
                        {t("projectSpace:hub.expOriginSnippet", { snippet: ref.snippet })}
                      </p>
                    )}

                    {/* Structured Proposed Rule Diff Preview Box */}
                    <div className="kb-exp-diff-box">
                      <div className="kb-exp-diff-box-head">
                        <span className="kb-exp-diff-box-title">
                          {t("projectSpace:hub.expRulePreviewHeading", {
                            scope: resolveScopeBadge(mem),
                          })}
                        </span>
                        <span className="kb-exp-diff-box-hint">
                          {t("projectSpace:hub.expCrossCliHint")}
                        </span>
                      </div>
                      <div className="kb-exp-diff-box-lines">
                        {contentLines.slice(0, 6).map((line, lIdx) => (
                          <div key={lIdx} className="kb-rev-diff-line is-add">
                            + {line}
                          </div>
                        ))}
                      </div>
                    </div>

                    <div className="kb-exp-hero-foot">
                      <span className="kb-exp-foot-meta">
                        {mem.evidence_count > 1
                          ? t("projectSpace:hub.expEvidenceCount", {
                              count: mem.evidence_count,
                            })
                          : t("projectSpace:hub.expReadyToAdoptHint")}
                      </span>

                      <div className="kb-exp-hero-ops">
                        <button
                          type="button"
                          className="kb-rev-footer-text-btn"
                          disabled={isBusy}
                          onClick={() => void handleReview(mem, "dismiss")}
                        >
                          {t("vault:memories.dismissBtn")}
                        </button>
                        <button
                          type="button"
                          className="kb-rev-btn-secondary"
                          disabled={isBusy}
                          onClick={() => setSkillModalMem(mem)}
                        >
                          {t("projectSpace:hub.expWriteSkillBtn")}
                        </button>
                        {mem.root_workspace_id && (
                          <button
                            type="button"
                            className="kb-rev-btn-secondary"
                            disabled={isBusy}
                            onClick={() =>
                              void handleReview(mem, "approve_project", mem.root_workspace_id)
                            }
                          >
                            {t("vault:memories.approveProjectBtn")}
                          </button>
                        )}
                        {mem.agent_id ? (
                          <button
                            type="button"
                            className="kb-rev-btn-primary"
                            disabled={isBusy}
                            onClick={() => void handleReview(mem, "approve_agent")}
                          >
                            {t("vault:memories.approveAgentBtn", {
                              name: agentById.get(mem.agent_id)?.name || "",
                            })}
                          </button>
                        ) : (
                          <button
                            type="button"
                            className="kb-rev-btn-primary"
                            disabled={isBusy}
                            onClick={() => void handleReview(mem, "approve_global")}
                          >
                            {t("vault:memories.approveGlobalBtn")}
                          </button>
                        )}
                      </div>
                    </div>
                  </article>
                );
              })}
            </section>
          )}

          {filter === "pending" && visiblePending.length === 0 && (
            <div className="kb-exp-empty-card">
              <p>{t("projectSpace:knowledgeHub.expEmptyPending")}</p>
            </div>
          )}

          {/* Verified Active Experiences Section (Minimal 42px hairline rows) */}
          {filter !== "pending" || approvedList.length > 0 ? (
            <section className="kb-exp-active-section">
              <div className="kb-exp-active-head">
                <h3 className="kb-exp-active-title">
                  {t("projectSpace:hub.expVerifiedSectionTitle", {
                    count: visibleApproved.length,
                  })}
                </h3>

                {filterAgents.length > 0 && (
                  <div className="kb-pop-anchor" ref={agentMenuRef}>
                    <button
                      type="button"
                      className="kb-exp-agent-filter-btn"
                      onClick={() => setAgentMenuOpen((v) => !v)}
                    >
                      <span>{selectedAgentLabel}</span>
                      <ChevronDownIcon size={11} />
                    </button>
                    {agentMenuOpen && (
                      <div className="kb-popover-menu is-right">
                        <button
                          type="button"
                          className={`kb-popover-action ${
                            agentFilterId === "all" ? "is-active" : ""
                          }`}
                          onClick={() => {
                            setAgentFilterId("all");
                            closeAgentMenu();
                          }}
                        >
                          {t("projectSpace:hub.expAllAgents")}
                        </button>
                        {filterAgents.map((ag) => (
                          <button
                            key={ag.id}
                            type="button"
                            className={`kb-popover-action ${
                              agentFilterId === ag.id ? "is-active" : ""
                            }`}
                            onClick={() => {
                              setAgentFilterId(ag.id);
                              closeAgentMenu();
                            }}
                          >
                            {ag.name}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </div>

              {visibleApproved.length === 0 ? (
                <div className="kb-exp-empty-card">
                  <p>{t("projectSpace:knowledgeHub.expEmptyApproved")}</p>
                </div>
              ) : (
                <div className="kb-exp-rows">
                  {visibleApproved.map((mem) => {
                    const ownerName = resolveOwnerName(mem);
                    const tone = toneForKey(ownerName);
                    const isBusy = busyId === mem.id;
                    return (
                      <div
                        key={mem.id}
                        className={`kb-exp-row ${!mem.enabled ? "is-disabled" : ""}`}
                      >
                        <button
                          type="button"
                          className="kb-exp-row-main"
                          onClick={() => openModal({ type: "memory", existing: mem })}
                          title={mem.content}
                        >
                          <span
                            className="kb-exp-avatar is-xs"
                            style={{ background: tone.bg, color: tone.fg }}
                          >
                            {ownerName.slice(0, 1)}
                          </span>
                          <span className="kb-exp-row-agent">{ownerName}</span>
                          <span className="kb-exp-row-text">{mem.title || mem.content}</span>
                        </button>

                        <div className="kb-exp-row-right">
                          {mem.linked_skill_name && (
                            <span
                              className="kb-status-pill is-green"
                              title={t("projectSpace:hub.expLinkedSkillTip", {
                                name: mem.linked_skill_name,
                              })}
                            >
                              {t("projectSpace:hub.expLinkedSkillBadge", {
                                name: mem.linked_skill_name,
                              })}
                            </span>
                          )}
                          <span className="kb-exp-row-meta">
                            {t("projectSpace:hub.expVerifiedTimes", {
                              count: Math.max(1, mem.evidence_count),
                            })}
                          </span>
                          <span
                            className={`kb-status-pill ${
                              mem.enabled ? "is-green" : "is-muted"
                            }`}
                          >
                            {mem.enabled
                              ? t("projectSpace:hub.expActiveBadge")
                              : t("projectSpace:hub.expPausedBadge")}
                          </span>
                          <div className="kb-exp-row-hover-ops">
                            <button
                              type="button"
                              className="kb-exp-skill-btn"
                              disabled={isBusy}
                              onClick={() => setSkillModalMem(mem)}
                            >
                              {mem.linked_skill_name
                                ? t("projectSpace:hub.expUpdateSkillBtn")
                                : t("projectSpace:hub.expWriteSkillBtn")}
                            </button>
                            <ToggleSwitch
                              checked={mem.enabled}
                              disabled={isBusy}
                              onChange={(next) => void handleToggleEnabled(mem, next)}
                            />
                            <button
                              type="button"
                              className="kb-exp-del-btn"
                              onClick={() => handleDelete(mem)}
                            >
                              {t("common:actions.delete")}
                            </button>
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          ) : null}
        </div>
      </div>
      {skillModalMem && (
        <AdoptMemoryToSkillModal
          memory={skillModalMem}
          skills={skills}
          agentName={
            skillModalMem.agent_id
              ? agentById.get(skillModalMem.agent_id)?.name
              : undefined
          }
          projectName={
            skillModalMem.root_workspace_id
              ? rootById.get(skillModalMem.root_workspace_id)
              : undefined
          }
          onClose={() => setSkillModalMem(null)}
          onAdopted={(res) => {
            setSkillModalMem(null);
            toast(
              t("projectSpace:hub.skillModalSuccessToast", { name: res.skill.name })
            );
          }}
        />
      )}
    </div>
  );
};
