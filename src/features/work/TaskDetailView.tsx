import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { WorkDeliveryDock } from "@/features/work/WorkDeliveryDock";
import type { ProjectedTaskCard } from "@/features/work/taskProjection";
import { AgentAvatar } from "@/shared/ui/Avatar";
import {
  ArrowLeftIcon,
  ChatRailIcon,
  ChevronRightIcon,
  FileTextIcon,
} from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";
import { workStatusBadgeClass } from "@/shared/utils/workOrder";

interface TaskDetailViewProps {
  card: ProjectedTaskCard;
  onBack: () => void;
}

/**
 * 02 · Full-Page Task Detail & L1/L2 Observability Drill-Down.
 * - Top 52px breadcrumb bar (`← Tasks / Project / Task Title` + L1 Overview & Artifacts / L2 Execution Logs toggle).
 * - L1 Causal Overview strip (original requirements brief collapsible, assignees, source room, artifacts).
 * - Embeds battle-tested `WorkDeliveryDock` cleanly without duplicate headers.
 */
export const TaskDetailView: React.FC<TaskDetailViewProps> = ({ card, onBack }) => {
  const { t } = useTranslation(["work", "common"]);
  const selectRoom = useAppStore((s) => s.selectRoom);

  const [detailLayer, setDetailLayer] = useState<"l1" | "l2">("l1");
  const [briefExpanded, setBriefExpanded] = useState(false);

  const { order } = card;
  const briefText = useMemo(() => order.brief?.trim() || "", [order.brief]);
  const isLongBrief = briefText.length > 140 || briefText.includes("\n");

  return (
    <div className="tk-detail-stage one-view-enter">
      <header className="tk-topbar" data-tauri-drag-region>
        <div className="tk-topbar-left tk-detail-crumb-wrap">
          <button
            type="button"
            className="tk-back-btn"
            onClick={onBack}
            title={t("work:board.backToBoardBtn")}
          >
            <ArrowLeftIcon size={14.5} />
            <span>{t("work:board.title")}</span>
          </button>
          <span className="tk-crumb-sep" aria-hidden="true">
            /
          </span>
          <span className="tk-crumb-ws">{card.workspaceName}</span>
          <span className="tk-crumb-sep" aria-hidden="true">
            /
          </span>
          <h1 className="tk-detail-title" title={order.title}>
            {order.title}
          </h1>
          <span className={`badge ${workStatusBadgeClass(order.status)}`}>
            {String(
              t(`work:status.${order.status}` as never, { defaultValue: order.status } as never)
            )}
          </span>
        </div>

        <div className="tk-topbar-right">
          <div className="tk-view-switch" role="tablist" aria-label={t("work:board.layerSwitchLabel")}>
            <button
              type="button"
              role="tab"
              aria-selected={detailLayer === "l1"}
              className={`tk-view-switch-btn ${detailLayer === "l1" ? "active" : ""}`}
              onClick={() => setDetailLayer("l1")}
            >
              <span>{t("work:board.layerL1")}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={detailLayer === "l2"}
              className={`tk-view-switch-btn ${detailLayer === "l2" ? "active" : ""}`}
              onClick={() => setDetailLayer("l2")}
            >
              <span>{t("work:board.layerL2")}</span>
            </button>
          </div>

          {order.source_room_id && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void selectRoom(order.source_room_id)}
            >
              <ChatRailIcon size={13} />
              <span>{t("work:hub.jumpToChat")}</span>
            </button>
          )}
        </div>
      </header>

      <div className="tk-detail-overview">
        <div className="tk-detail-meta-strip">
          <div className="tk-detail-meta-item">
            <span className="tk-detail-meta-label">{t("work:board.metaOwners")}</span>
            <div className="tk-detail-owners">
              {card.assignees.length === 0 ? (
                <span className="tk-detail-meta-val">—</span>
              ) : (
                card.assignees.map((ag) => (
                  <span key={ag.id} className="tk-owner-chip">
                    <AgentAvatar emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
                    <span>{ag.name}</span>
                  </span>
                ))
              )}
            </div>
          </div>

          <div className="tk-detail-meta-item">
            <span className="tk-detail-meta-label">{t("work:board.metaProgress")}</span>
            <span className="tk-detail-meta-val">
              {t("work:board.unitProgressShort", {
                done: card.completedUnits,
                total: card.totalUnits,
              })}
            </span>
          </div>

          {card.artifactCount > 0 && (
            <div className="tk-detail-meta-item">
              <span className="tk-detail-meta-label">{t("work:board.metaArtifacts")}</span>
              <span className="tk-detail-meta-val is-inline">
                <FileTextIcon size={12} />
                <span>{card.artifactCount}</span>
              </span>
            </div>
          )}

          <div className="tk-detail-meta-item">
            <span className="tk-detail-meta-label">{t("work:board.metaUpdated")}</span>
            <span className="tk-detail-meta-val">{formatTimestamp(order.updated_at)}</span>
          </div>
        </div>

        {briefText && (
          <div className={`tk-detail-brief-box ${briefExpanded ? "is-expanded" : ""}`}>
            <button
              type="button"
              className="tk-detail-brief-toggle"
              onClick={() => isLongBrief && setBriefExpanded((v) => !v)}
              style={{ cursor: isLongBrief ? "pointer" : "default" }}
            >
              <span className="tk-detail-brief-label">{t("work:board.rawBriefLabel")}</span>
              <span className="tk-detail-brief-preview">{briefText}</span>
              {isLongBrief && (
                <ChevronRightIcon
                  size={12}
                  className={`tk-detail-brief-chevron ${briefExpanded ? "is-open" : ""}`}
                />
              )}
            </button>
            {briefExpanded && <div className="tk-detail-brief-full">{briefText}</div>}
          </div>
        )}
      </div>

      <div className="tk-detail-dock-host">
        <WorkDeliveryDock
          orderId={order.id}
          hideHeader
          preferredBodyTab={detailLayer === "l2" ? "activity" : "artifacts"}
        />
      </div>
    </div>
  );
};
