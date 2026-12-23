import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { AgentJournal, Room } from "@/shared/types/domain";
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

  const [kindFilter, setKindFilter] = useState<KindFilter>("all");
  const [agentFilter, setAgentFilter] = useState<string>("all");
  const [targetAgentId, setTargetAgentId] = useState<string>(workMembers[0]?.id || "");
  const [busyGenerate, setBusyGenerate] = useState(false);
  const [busyWeekly, setBusyWeekly] = useState(false);

  const effectiveTargetId =
    workMembers.some((m) => m.id === targetAgentId) ? targetAgentId : workMembers[0]?.id || "";

  const filtered = useMemo(
    () =>
      journals.filter((j) => {
        if (kindFilter !== "all" && j.kind !== kindFilter) return false;
        if (agentFilter !== "all" && j.agent_id !== agentFilter) return false;
        return true;
      }),
    [journals, kindFilter, agentFilter]
  );

  const handleGenerateNow = async () => {
    if (busyGenerate || !effectiveTargetId || isDissolved) return;
    setBusyGenerate(true);
    try {
      const created = await ipc.generateMemberStageReport(room.id, effectiveTargetId);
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
            <select
              className="select journal-agent-select"
              value={effectiveTargetId}
              onChange={(e) => setTargetAgentId(e.target.value)}
            >
              {workMembers.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.display_name}
                </option>
              ))}
            </select>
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
          <select
            className="select journal-filter-member"
            value={agentFilter}
            onChange={(e) => setAgentFilter(e.target.value)}
          >
            <option value="all">{t("common:labels.all")}</option>
            {workMembers.map((m) => (
              <option key={m.id} value={m.id}>
                {m.display_name}
              </option>
            ))}
          </select>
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
        <div className="milestone-list">
          {filtered.map((j) => {
            const isWeekly = j.kind === "weekly";
            const rangeLabel =
              j.start_msg_id > 0 && j.end_msg_id >= j.start_msg_id
                ? `#${j.start_msg_id} ~ #${j.end_msg_id}`
                : j.end_msg_id > 0
                  ? `#${j.end_msg_id}`
                  : "";
            const jumpId = j.start_msg_id > 0 ? j.start_msg_id : j.end_msg_id;

            return (
              <div key={j.id} className="milestone-card">
                <div className="milestone-card-head">
                  <div className="milestone-card-title-row">
                    <span
                      className={`milestone-seq-badge ${isWeekly ? "is-weekly" : ""}`}
                    >
                      {isWeekly
                        ? t("chat:memoryDrawer.journals.kindWeekly")
                        : t("chat:memoryDrawer.journals.kindStage")}
                    </span>
                    <span className="milestone-card-title">{j.agent_name}</span>
                    {j.milestone_seq > 0 && (
                      <span className="journal-ms-tag">M{j.milestone_seq}</span>
                    )}
                    {renderAuthorBadge(j)}
                  </div>
                  <div className="milestone-card-meta">
                    <span>{j.period_key}</span>
                  </div>
                </div>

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
                      <span key={`${j.id}-deliv-${idx}`} className="milestone-deliv-tag">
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
                        {t("chat:memoryDrawer.milestones.rangeChip", { range: rangeLabel })}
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
                    <span className="journal-updated-time">{formatTimestamp(j.updated_at)}</span>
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
            );
          })}
        </div>
      )}
    </div>
  );
};
