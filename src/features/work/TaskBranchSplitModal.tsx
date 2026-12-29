import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ProjectedTaskCard,
  TaskDynamicSpawnSpec,
} from "@/features/work/taskProjection";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { normalizeAgentRoleKey } from "@/shared/utils/agentRoles";

interface TaskBranchSplitModalProps {
  parentCard: ProjectedTaskCard;
  siblingCards: ProjectedTaskCard[];
  onClose: () => void;
  onCreated: (childOrderId: string) => void;
}

/**
 * Clean Penpot `拆分分支` modal for spawning a real fractal child WorkOrder under a parent Task.
 * Supports picking an existing Agent or on-demand Dynamic Spawn specialist, optional target subdir,
 * and optional predecessor dependency (`dependsOnOrderIds`).
 */
export const TaskBranchSplitModal: React.FC<TaskBranchSplitModalProps> = ({
  parentCard,
  siblingCards,
  onClose,
  onCreated,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const agents = useAppStore((s) => s.agents);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const workspaces = useAppStore((s) => s.workspaces);
  const defaultWorkspace = useAppStore((s) => s.settings.default_workspace || s.defaultWorkspace);
  const toast = useAppStore((s) => s.toast);

  useEscapeKey(true, onClose);

  const nonAdminAgents = useMemo(
    () => agents.filter((a) => normalizeAgentRoleKey(a.title) !== "coordination"),
    [agents]
  );
  const teammates = useMemo(
    () => humanMembers.filter((m) => !m.isSelf),
    [humanMembers]
  );

  const [title, setTitle] = useState("");
  const [brief, setBrief] = useState("");
  const [assigneeKind, setAssigneeKind] = useState<"human" | "agent" | "spawn">("agent");
  const [selectedHumanId, setSelectedHumanId] = useState(teammates[0]?.id || "");
  const [selectedAgentId, setSelectedAgentId] = useState(nonAdminAgents[0]?.id || agents[0]?.id || "");
  const [spawnName, setSpawnName] = useState("");
  const [spawnSpecialty, setSpawnSpecialty] = useState("");
  const [targetSubdir, setTargetSubdir] = useState("");
  const [dependsOnId, setDependsOnId] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const parentCwd = useMemo(() => {
    const firstUnitCwd = parentCard.order.stages
      .flatMap((s) => s.units)
      .map((u) => u.target_cwd?.trim())
      .find(Boolean);
    if (firstUnitCwd) return firstUnitCwd;
    const ws = workspaces.find((w) => w.id === parentCard.workspaceId);
    return ws?.cwd || defaultWorkspace || "";
  }, [parentCard, workspaces, defaultWorkspace]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanTitle = title.trim();
    if (!cleanTitle) {
      toast(t("work:create.needTitle"));
      return;
    }
    const selectedHuman =
      assigneeKind === "human"
        ? teammates.find((m) => m.id === selectedHumanId) || null
        : null;
    if (assigneeKind === "human" && !selectedHuman) {
      toast(t("work:taskRoom.branchNeedHumanMember"));
      return;
    }

    const fallbackAgentId =
      selectedAgentId || nonAdminAgents[0]?.id || agents[0]?.id || "";
    if (assigneeKind !== "human" && !fallbackAgentId) {
      toast(t("work:create.needAgent"));
      return;
    }

    const isHumanBranch = assigneeKind === "human" && Boolean(selectedHuman);
    const extraParts: string[] = [];
    if (brief.trim()) extraParts.push(brief.trim());
    if (!isHumanBranch && targetSubdir.trim()) {
      extraParts.push(`Target scope directory: ${targetSubdir.trim()}`);
    }
    if (assigneeKind === "spawn" && spawnName.trim()) {
      extraParts.push(
        `Specialist role: ${spawnName.trim()}${spawnSpecialty.trim() ? ` — ${spawnSpecialty.trim()}` : ""}`
      );
    }

    const dynamicSpawns: TaskDynamicSpawnSpec[] =
      assigneeKind === "spawn" && spawnName.trim()
        ? [
            {
              id: `sp_branch_${Date.now()}`,
              name: spawnName.trim(),
              roleKey: "execution",
              specialty: spawnSpecialty.trim(),
              targetSubdir: targetSubdir.trim() || undefined,
            },
          ]
        : [];

    const initialTaskMeta: Record<string, unknown> = {};
    if (isHumanBranch && selectedHuman) {
      initialTaskMeta.humanOwnerMemberId = selectedHuman.id;
      initialTaskMeta.humanOwnerName = selectedHuman.name;
    }
    if (dynamicSpawns.length > 0) {
      initialTaskMeta.dynamicSpawns = dynamicSpawns;
    }

    setSubmitting(true);
    try {
      const created = await ipc.createWorkOrder({
        title: cleanTitle,
        brief: extraParts.join("\n\n") || cleanTitle,
        root_workspace_id: parentCard.workspaceId || parentCard.order.root_workspace_id,
        source_room_id: parentCard.order.source_room_id,
        source_doc_ids: parentCard.order.source_doc_ids,
        isolation_mode: isHumanBranch ? "in_place" : parentCard.order.isolation_mode,
        approval_policy: isHumanBranch ? "supervised" : parentCard.order.approval_policy,
        max_rework_rounds: 2,
        parent_order_id: parentCard.order.id,
        depends_on_order_ids: dependsOnId ? [dependsOnId] : [],
        execution_mode: isHumanBranch ? "human_member" : "direct_agent",
        raw_input: brief.trim() || cleanTitle,
        task_meta: initialTaskMeta,
        stages: isHumanBranch
          ? []
          : [
              {
                title: cleanTitle,
                role_key: "execution",
                stage_kind: "produce",
                units: [
                  {
                    title:
                      assigneeKind === "spawn" && spawnName.trim()
                        ? spawnName.trim()
                        : cleanTitle,
                    brief_override: extraParts.join("\n") || undefined,
                    workspace_id: parentCard.workspaceId || parentCard.order.root_workspace_id,
                    target_cwd: parentCwd,
                    agent_id: fallbackAgentId,
                  },
                ],
              },
            ],
      });

      // Only auto-start local AI when it's an AI branch with no unfinished predecessor dependency.
      const depUnfinished = Boolean(
        dependsOnId &&
          siblingCards.some(
            (s) => s.order.id === dependsOnId && s.column !== "done"
          )
      );
      if (!isHumanBranch && !depUnfinished && created.status === "pending_approval") {
        await ipc.approveWorkOrder(created.id).catch(() => {});
      }

      toast(
        isHumanBranch && selectedHuman
          ? t("work:createV2.humanAssignedToast", { name: selectedHuman.name })
          : t("work:taskRoom.branchCreatedToast", { title: created.title })
      );
      onCreated(created.id);
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <form className="modal-card tr-split-modal" onSubmit={(e) => void handleSubmit(e)}>
        <header className="tr-split-modal-head">
          <div>
            <h3>{t("work:taskRoom.splitModalTitle")}</h3>
            <p>{t("work:taskRoom.splitModalSub", { parent: parentCard.order.title })}</p>
          </div>
          <button
            type="button"
            className="tkc-icon-btn"
            aria-label="Close"
            onClick={onClose}
          >
            ×
          </button>
        </header>

        <div className="tr-split-modal-body">
          <label className="tr-field">
            <span>{t("work:taskRoom.branchTitleLabel")}</span>
            <input
              type="text"
              className="tr-qside-input"
              autoFocus
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder={t("work:taskRoom.branchTitlePlaceholder")}
            />
          </label>

          <label className="tr-field">
            <span>{t("work:taskRoom.branchBriefLabel")}</span>
            <textarea
              className="tr-qside-textarea"
              rows={3}
              value={brief}
              onChange={(e) => setBrief(e.target.value)}
              placeholder={t("work:taskRoom.branchBriefPlaceholder")}
            />
          </label>

          <div className="tr-field">
            <div className="tr-field-row-head">
              <span>{t("work:taskRoom.branchAssigneeLabel")}</span>
              <div className="tkc-pop-mode-tabs tr-inline-mode-tabs">
                <button
                  type="button"
                  className={`tkc-pop-mode-btn ${assigneeKind === "human" ? "active" : ""}`}
                  onClick={() => setAssigneeKind("human")}
                >
                  {t("work:taskRoom.branchTabHuman")}
                </button>
                <button
                  type="button"
                  className={`tkc-pop-mode-btn ${assigneeKind === "agent" ? "active" : ""}`}
                  onClick={() => setAssigneeKind("agent")}
                >
                  {t("work:createV2.popTabRoster")}
                </button>
                <button
                  type="button"
                  className={`tkc-pop-mode-btn ${assigneeKind === "spawn" ? "active" : ""}`}
                  onClick={() => setAssigneeKind("spawn")}
                >
                  {t("work:createV2.popTabDynamicSpawn")}
                </button>
              </div>
            </div>

            {assigneeKind === "human" ? (
              <div className="tr-split-human-box">
                <p className="tr-split-human-hint">{t("work:taskRoom.branchHumanNoAiHint")}</p>
                {teammates.length === 0 ? (
                  <div className="tkc-menu-empty">{t("work:createV2.noHumanMembersHint")}</div>
                ) : (
                  <div className="tr-split-agent-grid">
                    {teammates.map((m) => (
                      <button
                        key={m.id}
                        type="button"
                        className={`tr-split-agent-card ${selectedHumanId === m.id ? "active" : ""}`}
                        onClick={() => setSelectedHumanId(m.id)}
                      >
                        <span className="tkc-human-dot is-owner">
                          {m.avatarText || m.name.slice(0, 1)}
                        </span>
                        <div className="tr-split-agent-text">
                          <span className="tr-split-agent-name">{m.name}</span>
                          {m.roleTitle && <span className="tr-split-agent-sub">{m.roleTitle}</span>}
                        </div>
                      </button>
                    ))}
                  </div>
                )}
              </div>
            ) : assigneeKind === "agent" ? (
              <div className="tr-split-agent-grid">
                {nonAdminAgents.map((ag) => (
                  <button
                    key={ag.id}
                    type="button"
                    className={`tr-split-agent-card ${selectedAgentId === ag.id ? "active" : ""}`}
                    onClick={() => setSelectedAgentId(ag.id)}
                  >
                    <AgentAvatar emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
                    <div className="tr-split-agent-text">
                      <span className="tr-split-agent-name">{ag.name}</span>
                      {ag.title && <span className="tr-split-agent-sub">{ag.title}</span>}
                    </div>
                  </button>
                ))}
              </div>
            ) : (
              <div className="tr-split-spawn-box">
                <input
                  type="text"
                  className="tr-qside-input"
                  value={spawnName}
                  onChange={(e) => setSpawnName(e.target.value)}
                  placeholder={t("work:createV2.spawnNamePlaceholder")}
                />
                <input
                  type="text"
                  className="tr-qside-input"
                  value={spawnSpecialty}
                  onChange={(e) => setSpawnSpecialty(e.target.value)}
                  placeholder={t("work:createV2.spawnSpecPlaceholder")}
                />
              </div>
            )}
          </div>

          <div className={assigneeKind === "human" ? "tr-field" : "tr-split-two-col"}>
            {assigneeKind !== "human" && (
              <label className="tr-field">
                <span>{t("work:taskRoom.branchSubdirLabel")}</span>
                <input
                  type="text"
                  className="tr-qside-input is-mono"
                  value={targetSubdir}
                  onChange={(e) => setTargetSubdir(e.target.value)}
                  placeholder={t("work:createV2.unitSubdirPlaceholder")}
                />
              </label>
            )}

            <label className="tr-field">
              <span>{t("work:taskRoom.branchDependsLabel")}</span>
              <select
                className="tr-qside-input"
                value={dependsOnId}
                onChange={(e) => setDependsOnId(e.target.value)}
              >
                <option value="">{t("work:taskRoom.branchNoDependsOption")}</option>
                {siblingCards.map((sib) => (
                  <option key={sib.order.id} value={sib.order.id}>
                    {sib.order.title}
                  </option>
                ))}
              </select>
            </label>
          </div>
        </div>

        <footer className="tr-split-modal-foot">
          <button
            type="button"
            className="tr-btn-outline"
            disabled={submitting}
            onClick={onClose}
          >
            {t("common:actions.cancel")}
          </button>
          <button
            type="submit"
            className="tr-btn-obsidian"
            disabled={submitting || !title.trim()}
          >
            {submitting ? t("common:status.loading") : t("work:taskRoom.splitSubmitBtn")}
          </button>
        </footer>
      </form>
    </div>
  );
};
