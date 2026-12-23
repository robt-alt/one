import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { AgentJournal, Room } from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";
import { formatTimestamp } from "@/shared/utils/formatters";

interface RoomJournalsTabProps {
  room: Room;
  journals: AgentJournal[];
  loading: boolean;
  onRefresh: () => Promise<void>;
  onJumpToRange: (msgId: number) => void;
}

type KindFilter = "all" | "stage" | "weekly";

export const RoomJournalsTab: React.FC<RoomJournalsTabProps> = ({
  room,
  journals,
  loading,
  onRefresh,
  onJumpToRange,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const isDissolved = Boolean(room.dissolved_at);
  const workMembers = useMemo(
    () => room.members.filter((m) => m.id !== room.admin_agent_id),
    [room.members, room.admin_agent_id]
  );
  const memberById = useMemo(
    () => new Map(room.members.map((m) => [m.id, m])),
    [room.members]
  );

  const [kindFilter, setKindFilter] = useState<KindFilter>("all");
  const [agentFilter, setAgentFilter] = useState<string>("all");
  const [targetAgentId, setTargetAgentId] = useState<string>(workMembers[0]?.id || "");
  const [busyGenerate, setBusyGenerate] = useState(false);
  const [busyWeekly, setBusyWeekly] = useState(false);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());

  const effectiveTargetId =
    workMembers.some((m) => m.id === targetAgentId) ? targetAgentId : workMembers[0]?.id || "";

  const memberOptions = useMemo(
    () => workMembers.map((m) => ({ value: m.id, label: m.display_name })),
    [workMembers]
  );
  const filterMemberOptions = useMemo(
    () => [{ value: "all", label: t("common:labels.all") }, ...memberOptions],
    [memberOptions, t]
  );

  const filtered = useMemo(
    () =>
      journals.filter((j) => {
        if (kindFilter !== "all" && j.kind !== kindFilter) return false;
        if (agentFilter !== "all" && j.agent_id !== agentFilter) return false;
        return true;
      }),
    [journals, kindFilter, agentFilter]
  );

  // Group timeline entries by period_key (YYYY-MM-DD for stage reports, YYYY-Www for weekly)
  // while preserving newest-first chronological ordering.
  const timelineGroups = useMemo(() => {
    const groups: Array<{ period: string; items: AgentJournal[] }> = [];
    const byPeriod = new Map<string, AgentJournal[]>();
    for (const j of filtered) {
      const key = j.period_key || formatTimestamp(j.updated_at);
      let bucket = byPeriod.get(key);
      if (!bucket) {
        bucket = [];
        byPeriod.set(key, bucket);
        groups.push({ period: key, items: bucket });
      }
      bucket.push(j);
    }
    return groups;
  }, [filtered]);

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleGenerateNow = async () => {
    if (busyGenerate || !effectiveTargetId || isDissolved) return;
    setBusyGenerate(true);
    try {
      const created = await ipc.generateMemberStageReport(room.id, effectiveTargetId);
      setExpandedIds((prev) => {
        const next = new Set(prev);
        next.add(created.id);
        return next;
      });
      toast(
        t("chat:memoryDrawer.journals.generatedToast", {
          name: created.agent_name,
        })
      );
      await onRefresh();
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setBusyGenerate(false);
    }
  };

  const handleWeeklyRollup = async () => {
    if (busyWeekly || isDissolved) return;
    setBusyWeekly(true);
    try {
      const list = await ipc.generateRoomWeeklyRollup(
        room.id,
        agentFilter === "all" ? null : agentFilter
      );
      if (list.length === 0) {
        toast(t("chat:memoryDrawer.journals.weeklyEmptyToast"));
      } else {
        setExpandedIds((prev) => {
          const next = new Set(prev);
          next.add(list[0].id);
          return next;
        });
        toast(t("chat:memoryDrawer.journals.weeklyDoneToast", { count: list.length }));
      }
      await onRefresh();
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setBusyWeekly(false);
    }
  };

  const handleDelete = (j: AgentJournal) => {
    openModal({
      type: "confirm",
      title: t("chat:memoryDrawer.journals.deleteTitle"),
      message: t("chat:memoryDrawer.journals.deleteConfirm", {
        name: j.agent_name,
        period: j.period_key,
      }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        await ipc.deleteRoomJournal(j.id);
        setExpandedIds((prev) => {
          if (!prev.has(j.id)) return prev;
          const next = new Set(prev);
          next.delete(j.id);
          return next;
        });
        toast(t("chat:memoryDrawer.journals.deletedToast"));
        await onRefresh();
      },
    });
  };

  const renderAuthorBadge = (j: AgentJournal) => {
    if (j.author_mode === "peer_fallback") {
      return (
        <span className="journal-author-badge is-fallback">
          {t("chat:memoryDrawer.journals.authorPeer", { name: j.author_agent_name })}
        </span>
      );
    }
    if (j.author_mode === "admin_fallback") {
      return (
        <span className="journal-author-badge is-fallback">
          {t("chat:memoryDrawer.journals.authorAdmin", { name: j.author_agent_name })}
        </span>
      );
    }
    if (j.author_mode === "rule_fallback" && j.kind === "stage") {
      return (
        <span className="journal-author-badge">
          {t("chat:memoryDrawer.journals.authorRule")}
        </span>
      );
    }
    return null;
  };

  return (
    <div className="memory-tab-body">
      <div className="memory-phase-banner">
        <div className="memory-phase-banner-top">
          <span className="memory-phase-label">
            {t("chat:memoryDrawer.journals.bannerTitle")}
          </span>
          {!isDissolved && (
            <button
              type="button"
              className="btn btn-sm"
              disabled={busyWeekly}
              onClick={() => void handleWeeklyRollup()}
            >
              {busyWeekly
                ? t("chat:memoryDrawer.journals.rollingUp")
                : t("chat:memoryDrawer.journals.weeklyBtn")}
            </button>
          )}
        </div>
        <p className="memory-phase-hint">{t("chat:memoryDrawer.journals.bannerHint")}</p>

        {!isDissolved && workMembers.length > 0 && (
          <div className="journal-manual-bar">
            <Select
              size="sm"
              className="journal-agent-select"
              value={effectiveTargetId}
              options={memberOptions}
              onChange={setTargetAgentId}
            />
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busyGenerate}
              onClick={() => void handleGenerateNow()}
            >
              {busyGenerate
                ? t("chat:memoryDrawer.journals.generating")
                : t("chat:memoryDrawer.journals.generateNowBtn")}
            </button>
          </div>
        )}
      </div>

      <div className="journal-filter-row">
        <div className="journal-kind-pills">
          {(["all", "stage", "weekly"] as KindFilter[]).map((k) => (
            <button
              key={k}
              type="button"
              className={`journal-filter-pill ${kindFilter === k ? "is-active" : ""}`}
              onClick={() => setKindFilter(k)}
            >
              {t(`chat:memoryDrawer.journals.filter_${k}`)}
            </button>
          ))}
        </div>
        {workMembers.length > 1 && (
          <Select
            size="sm"
            className="journal-filter-member"
            value={agentFilter}
            options={filterMemberOptions}
            onChange={setAgentFilter}
          />
        )}
      </div>

      {loading && journals.length === 0 ? (
        <div className="memory-empty-state">{t("common:status.loading")}</div>
      ) : filtered.length === 0 ? (
        <div className="memory-empty-state">
          <div className="memory-empty-title">
            {t("chat:memoryDrawer.journals.emptyTitle")}
          </div>
          <div className="memory-empty-desc">
            {t("chat:memoryDrawer.journals.emptyDesc")}
          </div>
        </div>
      ) : (
        <div className="journal-timeline">
          {timelineGroups.map((group) => (
            <div key={group.period} className="journal-timeline-group">
              <div className="journal-timeline-date-row">
                <span className="journal-timeline-date-pill">{group.period}</span>
                <span className="journal-timeline-date-line" />
              </div>

              <div className="journal-timeline-items">
                {group.items.map((j) => {
                  const isWeekly = j.kind === "weekly";
                  const isExpanded = expandedIds.has(j.id);
                  const member = memberById.get(j.agent_id);
                  const rangeLabel =
                    j.start_msg_id > 0 && j.end_msg_id >= j.start_msg_id
                      ? `#${j.start_msg_id} ~ #${j.end_msg_id}`
                      : j.end_msg_id > 0
                        ? `#${j.end_msg_id}`
                        : "";
                  const jumpId = j.start_msg_id > 0 ? j.start_msg_id : j.end_msg_id;

                  return (
                    <div
                      key={j.id}
                      className={`journal-timeline-node ${isExpanded ? "is-expanded" : ""} ${isWeekly ? "is-weekly" : ""}`}
                    >
                      <span className="journal-timeline-dot" aria-hidden="true" />
                      <div className={`journal-tl-card ${isExpanded ? "is-expanded" : ""}`}>
                        <button
                          type="button"
                          className="journal-tl-trigger"
                          aria-expanded={isExpanded}
                          onClick={() => toggleExpand(j.id)}
                        >
                          <div className="journal-tl-head">
                            <div className="journal-tl-head-left">
                              {member && (
                                <span
                                  className="journal-tl-avatar"
                                  style={{ backgroundColor: member.avatar_color || "#1456f0" }}
                                  aria-hidden="true"
                                >
                                  {member.avatar_emoji || "🤖"}
                                </span>
                              )}
                              <span className="journal-tl-name">{j.agent_name}</span>
                              <span
                                className={`milestone-seq-badge ${isWeekly ? "is-weekly" : ""}`}
                              >
                                {isWeekly
                                  ? t("chat:memoryDrawer.journals.kindWeekly")
                                  : t("chat:memoryDrawer.journals.kindStage")}
                              </span>
                              {j.milestone_seq > 0 && (
                                <span className="journal-ms-tag">M{j.milestone_seq}</span>
                              )}
                            </div>
                            <div className="journal-tl-head-right">
                              <span className="journal-tl-time">
                                {formatTimestamp(j.updated_at)}
                              </span>
                              <span
                                className={`journal-tl-chevron ${isExpanded ? "is-open" : ""}`}
                                aria-hidden="true"
                              >
                                <ChevronRightIcon size={12} />
                              </span>
                            </div>
                          </div>

                          {!isExpanded && j.summary.trim() && (
                            <div className="journal-tl-preview">{j.summary}</div>
                          )}
                        </button>

                        {isExpanded && (
                          <div className="journal-tl-body">
                            {renderAuthorBadge(j) && (
                              <div className="journal-tl-badges">{renderAuthorBadge(j)}</div>
                            )}

                            <div className="milestone-card-summary">{j.summary}</div>

                            {j.responsibilities.trim() && (
                              <div className="journal-detail-line">
                                <span className="journal-detail-label">
                                  {t("chat:memoryDrawer.journals.respLabel")}
                                </span>
                                <span>{j.responsibilities}</span>
                              </div>
                            )}

                            {j.open_items.trim() && (
                              <div className="journal-detail-line">
                                <span className="journal-detail-label">
                                  {t("chat:memoryDrawer.journals.openLabel")}
                                </span>
                                <span>{j.open_items}</span>
                              </div>
                            )}

                            {j.deliverables.length > 0 && (
                              <div className="milestone-deliverables">
                                {j.deliverables.map((item, idx) => (
                                  <span
                                    key={`${j.id}-deliv-${idx}`}
                                    className="milestone-deliv-tag"
                                  >
                                    {item}
                                  </span>
                                ))}
                              </div>
                            )}

                            <div className="milestone-card-footer">
                              <div className="journal-footer-left">
                                {rangeLabel && jumpId > 0 && (
                                  <button
                                    type="button"
                                    className="milestone-range-btn"
                                    title={t("chat:memoryDrawer.journals.locateRangeTip")}
                                    onClick={() => onJumpToRange(jumpId)}
                                  >
                                    {t("chat:memoryDrawer.milestones.rangeChip", {
                                      range: rangeLabel,
                                    })}
                                  </button>
                                )}
                                {isWeekly && j.source_stage_ids.length > 0 && (
                                  <span className="journal-source-count">
                                    {t("chat:memoryDrawer.journals.sourceStages", {
                                      count: j.source_stage_ids.length,
                                    })}
                                  </span>
                                )}
                              </div>
                              <div className="milestone-card-actions">
                                {!isDissolved && (
                                  <button
                                    type="button"
                                    className="drawer-text-action is-danger"
                                    onClick={() => handleDelete(j)}
                                  >
                                    {t("common:actions.delete")}
                                  </button>
                                )}
                              </div>
                            </div>
                          </div>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
