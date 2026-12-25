import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  renderJournalMemberMentions,
  resolveJournalRoomDocs,
} from "@/features/chat/roomDocLineage";
import { journalMatchesTask } from "@/features/chat/RoomMilestonesTab";
import { ipc } from "@/shared/api/ipcClient";
import type { AgentJournal, Room, RoomDoc, RoomMilestone } from "@/shared/types/domain";
import { ChevronRightIcon, FileTextIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";
import { formatTimestamp } from "@/shared/utils/formatters";

interface RoomJournalsTabProps {
  room: Room;
  milestones: RoomMilestone[];
  journals: AgentJournal[];
  roomDocs: RoomDoc[];
  loading: boolean;
  taskFilterId: string | null;
  onSelectTaskFilter: (taskId: string) => void;
  onClearTaskFilter: () => void;
  onRefresh: () => Promise<void>;
  onJumpToRange: (msgId: number) => void;
  onOpenRoomDoc: (docId: number) => void;
}

type KindFilter = "all" | "stage" | "weekly";

export const RoomJournalsTab: React.FC<RoomJournalsTabProps> = ({
  room,
  milestones,
  journals,
  roomDocs,
  loading,
  taskFilterId,
  onSelectTaskFilter,
  onClearTaskFilter,
  onRefresh,
  onJumpToRange,
  onOpenRoomDoc,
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
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const [expandedWeeklySources, setExpandedWeeklySources] = useState<Set<string>>(() => new Set());
  const [dateGroupOverrides, setDateGroupOverrides] = useState<Record<string, boolean>>({});
  const [linkingJournalId, setLinkingJournalId] = useState<string | null>(null);
  const [savingLinkId, setSavingLinkId] = useState<string | null>(null);

  const taskById = useMemo(
    () => new Map(milestones.map((m) => [m.id, m])),
    [milestones]
  );
  const taskBySeq = useMemo(
    () => new Map(milestones.map((m) => [m.seq, m])),
    [milestones]
  );
  const journalById = useMemo(
    () => new Map(journals.map((j) => [j.id, j])),
    [journals]
  );
  const roomDocById = useMemo(
    () => new Map(roomDocs.map((d) => [d.id, d])),
    [roomDocs]
  );
  const resolveRoomDocsForJournal = (j: AgentJournal): RoomDoc[] =>
    resolveJournalRoomDocs(j, roomDocs, roomDocById);

  const handleToggleLinkedDoc = async (j: AgentJournal, targetDocId: number) => {
    if (savingLinkId || isDissolved) return;
    setSavingLinkId(j.id);
    try {
      const baseIds =
        j.room_doc_ids && j.room_doc_ids.length > 0
          ? [...j.room_doc_ids]
          : resolveRoomDocsForJournal(j).map((d) => d.id);
      const exists = baseIds.includes(targetDocId);
      const nextIds = exists
        ? baseIds.filter((id) => id !== targetDocId)
        : [...baseIds, targetDocId];
      await ipc.updateRoomJournalDocs(j.id, nextIds);
      toast(t("chat:memoryDrawer.journals.linkDocsUpdatedToast"));
      await onRefresh();
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSavingLinkId(null);
    }
  };
  const activeTaskFilter = taskFilterId ? taskById.get(taskFilterId) || null : null;

  const resolveTasksForJournal = (j: AgentJournal): RoomMilestone[] => {
    const out: RoomMilestone[] = [];
    const seen = new Set<string>();
    const ids =
      Array.isArray(j.milestone_ids) && j.milestone_ids.length > 0
        ? j.milestone_ids
        : j.milestone_id
          ? [j.milestone_id]
          : [];
    for (const id of ids) {
      const found = taskById.get(id);
      if (found && !seen.has(found.id)) {
        seen.add(found.id);
        out.push(found);
      }
    }
    if (out.length === 0 && j.milestone_seq > 0) {
      const bySeq = taskBySeq.get(j.milestone_seq);
      if (bySeq) out.push(bySeq);
    }
    out.sort((a, b) => a.seq - b.seq);
    return out;
  };

  const toggleWeeklySources = (weeklyId: string) => {
    setExpandedWeeklySources((prev) => {
      const next = new Set(prev);
      if (next.has(weeklyId)) next.delete(weeklyId);
      else next.add(weeklyId);
      return next;
    });
  };

  const toggleDateGroup = (period: string, currentlyOpen: boolean) => {
    setDateGroupOverrides((prev) => ({ ...prev, [period]: !currentlyOpen }));
  };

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
        if (activeTaskFilter && !journalMatchesTask(j, activeTaskFilter)) return false;
        return true;
      }),
    [journals, kindFilter, agentFilter, activeTaskFilter]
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
    if (j.author_mode === "rule_fallback") {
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

      {activeTaskFilter && (
        <div className="journal-task-filter-bar">
          <span className="journal-task-filter-text">
            {t("chat:memoryDrawer.journals.filterByTaskLabel", {
              seq: activeTaskFilter.seq,
              title: activeTaskFilter.title,
            })}
          </span>
          <button
            type="button"
            className="drawer-text-action"
            onClick={onClearTaskFilter}
          >
            {t("chat:memoryDrawer.journals.clearTaskFilter")}
          </button>
        </div>
      )}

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
          {timelineGroups.map((group, groupIndex) => {
            const defaultOpen = Boolean(activeTaskFilter) || groupIndex === 0;
            const dateExpanded = dateGroupOverrides[group.period] ?? defaultOpen;
            return (
            <div key={group.period} className="journal-timeline-group">
              <button
                type="button"
                className="journal-timeline-date-row is-collapsible"
                aria-expanded={dateExpanded}
                onClick={() => toggleDateGroup(group.period, dateExpanded)}
              >
                <span className="journal-timeline-date-pill">
                  <span
                    className={`journal-tl-chevron ${dateExpanded ? "is-open" : ""}`}
                    aria-hidden="true"
                  >
                    <ChevronRightIcon size={11} />
                  </span>
                  <span>{group.period}</span>
                  <span className="journal-timeline-date-count">{group.items.length}</span>
                </span>
                <span className="journal-timeline-date-line" />
              </button>

              {dateExpanded && (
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
                  const linkedTasks = resolveTasksForJournal(j);
                  const sourceStages = isWeekly
                    ? j.source_stage_ids
                        .map((sid) => journalById.get(sid))
                        .filter((item): item is AgentJournal => Boolean(item))
                    : [];
                  const sourcesOpen = expandedWeeklySources.has(j.id);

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
                              {linkedTasks.length > 0
                                ? linkedTasks.map((task) => (
                                    <span
                                      key={`${j.id}-h-${task.id}`}
                                      className="journal-ms-tag"
                                      title={`#${task.seq} ${task.title}`}
                                    >
                                      #{task.seq}
                                    </span>
                                  ))
                                : j.milestone_seq > 0 && (
                                    <span className="journal-ms-tag">#{j.milestone_seq}</span>
                                  )}
                              {(() => {
                                const linkedDocs = resolveRoomDocsForJournal(j);
                                if (linkedDocs.length === 0) return null;
                                return (
                                  <span
                                    className="journal-doc-count-tag"
                                    title={linkedDocs.map((d) => d.title).join("、")}
                                  >
                                    <FileTextIcon size={10.5} />
                                    <span>{linkedDocs.length}</span>
                                  </span>
                                );
                              })()}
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
                            <div className="journal-tl-preview">
                              {renderJournalMemberMentions(j.summary, memberById)}
                            </div>
                          )}
                        </button>

                        {isExpanded && (
                          <div className="journal-tl-body">
                            {renderAuthorBadge(j) && (
                              <div className="journal-tl-badges">{renderAuthorBadge(j)}</div>
                            )}

                            {linkedTasks.length > 0 && (
                              <div className="journal-task-chips">
                                {linkedTasks.map((task) => (
                                  <button
                                    key={`${j.id}-t-${task.id}`}
                                    type="button"
                                    className={`journal-task-chip ${taskFilterId === task.id ? "is-active" : ""}`}
                                    title={t("chat:memoryDrawer.journals.filterByTaskTip", {
                                      title: task.title,
                                    })}
                                    onClick={() =>
                                      taskFilterId === task.id
                                        ? onClearTaskFilter()
                                        : onSelectTaskFilter(task.id)
                                    }
                                  >
                                    #{task.seq} {task.title}
                                  </button>
                                ))}
                              </div>
                            )}

                            <div className="milestone-card-summary">
                              {renderJournalMemberMentions(j.summary, memberById)}
                            </div>

                            {j.responsibilities.trim() && (
                              <div className="journal-detail-line">
                                <span className="journal-detail-label">
                                  {t("chat:memoryDrawer.journals.respLabel")}
                                </span>
                                <span>
                                  {renderJournalMemberMentions(j.responsibilities, memberById)}
                                </span>
                              </div>
                            )}

                            {j.open_items.trim() && (
                              <div className="journal-detail-line">
                                <span className="journal-detail-label">
                                  {t("chat:memoryDrawer.journals.openLabel")}
                                </span>
                                <span>
                                  {renderJournalMemberMentions(j.open_items, memberById)}
                                </span>
                              </div>
                            )}

                            {(() => {
                              const linkedDocs = resolveRoomDocsForJournal(j);
                              const isPickerOpen = linkingJournalId === j.id;
                              if (linkedDocs.length === 0 && !isPickerOpen) return null;
                              const linkedIdSet = new Set(linkedDocs.map((d) => d.id));
                              return (
                                <div className="journal-doc-section">
                                  {linkedDocs.length > 0 && (
                                    <div className="journal-doc-chips">
                                      <span className="journal-doc-section-label">
                                        {t("chat:memoryDrawer.journals.linkedDocsLabel")}
                                      </span>
                                      {linkedDocs.map((doc) => (
                                        <button
                                          key={`${j.id}-rdoc-${doc.id}`}
                                          type="button"
                                          className="journal-doc-chip"
                                          title={t("chat:memoryDrawer.journals.openRoomDocTip", {
                                            title: doc.title,
                                          })}
                                          onClick={() => onOpenRoomDoc(doc.id)}
                                        >
                                          <FileTextIcon size={12} />
                                          <span className="journal-doc-chip-title">
                                            {doc.title}
                                          </span>
                                          <span className="journal-doc-chip-ver">
                                            v{doc.version}
                                          </span>
                                          <ChevronRightIcon size={11} />
                                        </button>
                                      ))}
                                    </div>
                                  )}
                                  {isPickerOpen && !isDissolved && roomDocs.length > 0 && (
                                    <div className="journal-doc-picker">
                                      <span className="journal-doc-picker-hint">
                                        {t("chat:memoryDrawer.journals.linkDocsHint")}
                                      </span>
                                      <div className="journal-doc-picker-list">
                                        {roomDocs.map((doc) => {
                                          const checked = linkedIdSet.has(doc.id);
                                          return (
                                            <button
                                              key={`${j.id}-pick-${doc.id}`}
                                              type="button"
                                              disabled={savingLinkId === j.id}
                                              className={`journal-doc-picker-chip ${checked ? "is-selected" : ""}`}
                                              onClick={() => void handleToggleLinkedDoc(j, doc.id)}
                                            >
                                              <span>{checked ? "✓" : "+"}</span>
                                              <span className="journal-doc-picker-title">
                                                #{doc.id} {doc.title}
                                              </span>
                                            </button>
                                          );
                                        })}
                                      </div>
                                    </div>
                                  )}
                                </div>
                              );
                            })()}

                            {j.deliverables.length > 0 && (
                              <div className="milestone-deliverables">
                                {j.deliverables.map((item, idx) => (
                                  <span
                                    key={`${j.id}-deliv-${idx}`}
                                    className="milestone-deliv-tag"
                                  >
                                    {renderJournalMemberMentions(item, memberById)}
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
                                {!isDissolved && roomDocs.length > 0 && (
                                  <button
                                    type="button"
                                    className={`milestone-range-btn ${linkingJournalId === j.id ? "is-active" : ""}`}
                                    onClick={() =>
                                      setLinkingJournalId((cur) => (cur === j.id ? null : j.id))
                                    }
                                  >
                                    {t("chat:memoryDrawer.journals.linkDocsBtn")}
                                  </button>
                                )}
                                {isWeekly && j.source_stage_ids.length > 0 && (
                                  <button
                                    type="button"
                                    className="journal-source-toggle"
                                    aria-expanded={sourcesOpen}
                                    onClick={() => toggleWeeklySources(j.id)}
                                  >
                                    {t("chat:memoryDrawer.journals.sourceStages", {
                                      count: j.source_stage_ids.length,
                                    })}
                                    <span className="journal-source-caret">
                                      {sourcesOpen ? "▾" : "▸"}
                                    </span>
                                  </button>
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

                            {isWeekly && sourcesOpen && (
                              <div className="journal-source-list">
                                {sourceStages.length > 0 ? (
                                  sourceStages.map((src) => {
                                    const srcJump =
                                      src.start_msg_id > 0 ? src.start_msg_id : src.end_msg_id;
                                    const srcTasks = resolveTasksForJournal(src);
                                    return (
                                      <div key={src.id} className="journal-source-item">
                                        <div className="journal-source-item-head">
                                          <span className="journal-source-period">
                                            {src.period_key}
                                          </span>
                                          {srcTasks.map((task) => (
                                            <span
                                              key={`${src.id}-st-${task.id}`}
                                              className="journal-ms-tag"
                                              title={task.title}
                                            >
                                              #{task.seq}
                                            </span>
                                          ))}
                                          {srcJump > 0 && (
                                            <button
                                              type="button"
                                              className="drawer-text-action"
                                              onClick={() => onJumpToRange(srcJump)}
                                            >
                                              #{src.start_msg_id}~#{src.end_msg_id}
                                            </button>
                                          )}
                                        </div>
                                        <div className="journal-source-summary">{src.summary}</div>
                                      </div>
                                    );
                                  })
                                ) : (
                                  <div className="journal-source-empty">
                                    {t("chat:memoryDrawer.journals.sourceStagesDeleted")}
                                  </div>
                                )}
                              </div>
                            )}
                          </div>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
              )}
            </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
