import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { Agent, Room } from "@/shared/types/domain";
import { getAgentRoleLabel, normalizeAgentRoleKey } from "@/shared/utils/agentRoles";
import { ChevronRightIcon } from "@/shared/ui/Icons";

interface WorkAssignReviewPanelProps {
  sourceRoom: Room | null;
  allAgents: Agent[];
  produceAgentIds: Set<string>;
  busy: boolean;
  onCancel: () => void;
  onConfirm: (agentIds: string[]) => Promise<void>;
}

interface CandidateItem {
  agent: Agent;
  displayName: string;
  roleKey: string;
  isProducer: boolean;
}

/**
 * Single-responsibility picker for assigning ANY agent(s) (current room members first, plus
 * expandable external Contacts) to run a real sandbox Review & QA stage.
 */
export const WorkAssignReviewPanel: React.FC<WorkAssignReviewPanelProps> = ({
  sourceRoom,
  allAgents,
  produceAgentIds,
  busy,
  onCancel,
  onConfirm,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [contactsExpanded, setContactsExpanded] = useState(false);

  const { roomCandidates, externalCandidates } = useMemo(() => {
    const adminId = sourceRoom?.admin_agent_id?.trim() || "";
    const inRoomSet = new Set<string>();
    const inRoom: CandidateItem[] = [];

    if (sourceRoom) {
      for (const m of sourceRoom.members) {
        const rk = normalizeAgentRoleKey(m.title);
        if (m.id === adminId || rk === "coordination" || m.provider === "builtin") continue;
        inRoomSet.add(m.id);
        inRoom.push({
          agent: m,
          displayName: m.display_name?.trim() || m.room_nickname?.trim() || m.name,
          roleKey: rk,
          isProducer: produceAgentIds.has(m.id),
        });
      }
    }

    // Sort room candidates: dedicated review/QA first, then non-producers, then producers.
    inRoom.sort((a, b) => {
      const aRev = a.roleKey === "review" ? 0 : 1;
      const bRev = b.roleKey === "review" ? 0 : 1;
      if (aRev !== bRev) return aRev - bRev;
      const aProd = a.isProducer ? 1 : 0;
      const bProd = b.isProducer ? 1 : 0;
      if (aProd !== bProd) return aProd - bProd;
      return a.displayName.localeCompare(b.displayName);
    });

    const external: CandidateItem[] = allAgents
      .filter((a) => {
        if (inRoomSet.has(a.id) || a.id === adminId) return false;
        const rk = normalizeAgentRoleKey(a.title);
        return rk !== "coordination" && a.provider !== "builtin";
      })
      .map((a) => ({
        agent: a,
        displayName: a.name,
        roleKey: normalizeAgentRoleKey(a.title),
        isProducer: produceAgentIds.has(a.id),
      }))
      .sort((a, b) => {
        const aRev = a.roleKey === "review" ? 0 : 1;
        const bRev = b.roleKey === "review" ? 0 : 1;
        if (aRev !== bRev) return aRev - bRev;
        return a.displayName.localeCompare(b.displayName);
      });

    return { roomCandidates: inRoom, externalCandidates: external };
  }, [sourceRoom, allAgents, produceAgentIds]);

  const toggleAgent = (id: string) => {
    setSelectedIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const showContacts = contactsExpanded || roomCandidates.length === 0;

  const renderChip = (item: CandidateItem) => {
    const checked = selectedIds.includes(item.agent.id);
    const roleLabel = getAgentRoleLabel(item.roleKey, t);
    return (
      <button
        key={item.agent.id}
        type="button"
        className={`wk-reviewer-chip ${checked ? "is-selected" : ""}`}
        onClick={() => toggleAgent(item.agent.id)}
      >
        <span className="wk-reviewer-check">{checked ? "✓" : ""}</span>
        <span className="wk-reviewer-emoji">{item.agent.avatar_emoji || "🤖"}</span>
        <span className="wk-reviewer-name">{item.displayName}</span>
        <span className="wk-reviewer-meta">{roleLabel}</span>
        {item.isProducer && (
          <span className="wk-reviewer-tag">{t("work:detail.assignReviewProducerTag")}</span>
        )}
      </button>
    );
  };

  return (
    <div className="wk-assign-review-box">
      <div className="wk-assign-review-head">
        <div className="wk-assign-review-title">{t("work:detail.assignReviewTitle")}</div>
        <div className="wk-assign-review-hint">{t("work:detail.assignReviewHint")}</div>
      </div>

      {roomCandidates.length > 0 && (
        <div className="wk-assign-review-group">
          <div className="wk-assign-review-group-label">
            {t("work:detail.assignReviewInRoomGroup")}
          </div>
          <div className="wk-reviewer-chip-grid">{roomCandidates.map(renderChip)}</div>
        </div>
      )}

      {externalCandidates.length > 0 && (
        <div className="wk-assign-review-group">
          <button
            type="button"
            className="wk-assign-review-toggle"
            onClick={() => setContactsExpanded((v) => !v)}
          >
            <span className={`wk-summary-chev ${showContacts ? "is-open" : ""}`}>
              <ChevronRightIcon size={12} />
            </span>
            <span>
              {t("work:detail.assignReviewContactsGroup", { count: externalCandidates.length })}
            </span>
          </button>
          {showContacts && (
            <div className="wk-reviewer-chip-grid">{externalCandidates.map(renderChip)}</div>
          )}
        </div>
      )}

      {roomCandidates.length === 0 && externalCandidates.length === 0 && (
        <div className="wk-assign-review-empty">{t("work:detail.assignReviewEmpty")}</div>
      )}

      <div className="wk-rework-acts">
        <button type="button" className="btn btn-sm" disabled={busy} onClick={onCancel}>
          {t("common:actions.cancel")}
        </button>
        <button
          type="button"
          className="btn btn-sm btn-primary"
          disabled={busy || selectedIds.length === 0}
          onClick={() => void onConfirm(selectedIds)}
        >
          {selectedIds.length > 0
            ? t("work:detail.assignReviewSubmitCount", { count: selectedIds.length })
            : t("work:detail.assignReviewSubmit")}
        </button>
      </div>
    </div>
  );
};
