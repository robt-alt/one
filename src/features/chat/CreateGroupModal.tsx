import { useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { RoomChatMode } from "@/shared/types/domain";
import { AgentAvatar, RoomAvatar } from "@/shared/ui/Avatar";
import { DualPanePicker, type PickerOption } from "@/shared/ui/DualPanePicker";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import {
  getAgentRoleLabel,
  MAX_MEMBERS_PER_ROLE,
  normalizeAgentRoleKey,
  selectIdsWithinRoleCap,
} from "@/shared/utils/agentRoles";
import { readFileAsBase64 } from "@/shared/utils/media";
import { buildWorkspaceSelectOptions } from "@/shared/utils/workspaceTree";

interface CreateGroupModalProps {
  initialWorkspaceId?: string;
  onClose: () => void;
}

export const CreateGroupModal: React.FC<CreateGroupModalProps> = ({
  initialWorkspaceId,
  onClose,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const agents = useAppStore((s) => s.agents);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const settings = useAppStore((s) => s.settings);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const setTab = useAppStore((s) => s.setTab);
  const toast = useAppStore((s) => s.toast);

  const defaultAdminId = settings.default_admin_agent_id;
  const activeWsId = rooms.find((r) => r.id === activeRoomId)?.workspace_id;
  const initialWs =
    workspaces.find((w) => w.id === initialWorkspaceId)?.id ||
    workspaces.find((w) => w.id === activeWsId)?.id ||
    (!settings.admin_onboarding_completed
      ? workspaces.find((w) => !w.is_default)?.id
      : undefined) ||
    workspaces.find((w) => w.is_default)?.id ||
    workspaces[0]?.id ||
    "";

  const [mode, setMode] = useState<RoomChatMode>("chief");
  const [name, setName] = useState("");
  const [workspaceId, setWorkspaceId] = useState(initialWs);
  const [autoRelay, setAutoRelay] = useState(settings.default_auto_relay);
  const [maxHops, setMaxHops] = useState(
    settings.default_max_hops > 0 ? String(settings.default_max_hops) : ""
  );
  const [selectedIds, setSelectedIds] = useState<string[]>(
    defaultAdminId && agents.some((a) => a.id === defaultAdminId) ? [defaultAdminId] : []
  );
  const [roleLeads, setRoleLeads] = useState<Record<string, string>>({});
  const [avatarUrl, setAvatarUrl] = useState("");
  const [creating, setCreating] = useState(false);
  const avatarFileRef = useRef<HTMLInputElement>(null);

  const specialistPoolCount = useMemo(
    () => agents.filter((a) => a.id !== defaultAdminId).length,
    [agents, defaultAdminId]
  );

  const workspaceOptions = useMemo(() => buildWorkspaceSelectOptions(workspaces), [workspaces]);

  const handleUploadAvatar = async (file: File) => {
    try {
      const b64 = await readFileAsBase64(file);
      const att = await ipc.uploadFileBytes(file.name, b64, file.type);
      setAvatarUrl(att.url);
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);

  // Track per-role selected counts and effective Role Lead (first selected non-admin per role,
  // overridable with one click before creating the group).
  const { selectedRoleCounts, effectiveRoleLeads } = useMemo(() => {
    const counts = new Map<string, number>();
    const firstByRole = new Map<string, string>();
    const selectedNonAdminSet = new Set<string>();
    for (const id of selectedIds) {
      if (id === defaultAdminId) continue;
      const ag = agentById.get(id);
      if (!ag) continue;
      selectedNonAdminSet.add(id);
      const rk = normalizeAgentRoleKey(ag.title);
      counts.set(rk, (counts.get(rk) || 0) + 1);
      if (!firstByRole.has(rk)) {
        firstByRole.set(rk, id);
      }
    }
    const leads: Record<string, string> = {};
    for (const [rk, firstId] of firstByRole.entries()) {
      const preferred = roleLeads[rk];
      const prefAgent = preferred ? agentById.get(preferred) : undefined;
      if (
        preferred &&
        selectedNonAdminSet.has(preferred) &&
        prefAgent &&
        normalizeAgentRoleKey(prefAgent.title) === rk
      ) {
        leads[rk] = preferred;
      } else {
        leads[rk] = firstId;
      }
    }
    return { selectedRoleCounts: counts, effectiveRoleLeads: leads };
  }, [selectedIds, defaultAdminId, agentById, roleLeads]);

  const handleSelectAllVisible = (visibleOptions: PickerOption[]) => {
    setSelectedIds(
      selectIdsWithinRoleCap(
        selectedIds,
        visibleOptions.map((o) => o.id),
        agentById,
        selectedRoleCounts,
        { enforceCap: true, exemptAgentId: defaultAdminId }
      )
    );
  };

  const options: PickerOption[] = useMemo(() => {
    const sorted = [...agents].sort(
      (a, b) => Number(b.id === defaultAdminId) - Number(a.id === defaultAdminId)
    );
    const selectedSet = new Set(selectedIds);
    return sorted.map((a) => {
      const isDefAdmin = a.id === defaultAdminId;
      const rk = normalizeAgentRoleKey(a.title);
      const roleLabel = getAgentRoleLabel(a.title, t);
      const roleCount = selectedRoleCounts.get(rk) || 0;
      const isChecked = selectedSet.has(a.id);
      const isRoleFull = !isDefAdmin && !isChecked && roleCount >= MAX_MEMBERS_PER_ROLE;
      const isMultiRoleSelected = !isDefAdmin && isChecked && roleCount >= 2;
      const isLead = isMultiRoleSelected && effectiveRoleLeads[rk] === a.id;

      return {
        id: a.id,
        name: a.name,
        subtitle: [roleLabel, a.personality, a.provider].filter(Boolean).join(" · "),
        category: a.provider,
        badge: isDefAdmin ? t("chat:createGroup.defaultAdminTag") : undefined,
        locked: isDefAdmin,
        disabled: isRoleFull,
        disabledBadge: isRoleFull
          ? t("chat:createGroup.roleFullBadge", { max: MAX_MEMBERS_PER_ROLE })
          : undefined,
        disabledTip: isRoleFull
          ? t("chat:createGroup.roleFullTip", { max: MAX_MEMBERS_PER_ROLE, role: roleLabel })
          : undefined,
        selectedAction: isMultiRoleSelected ? (
          isLead ? (
            <span className="role-lead-pill">★ {t("chat:createGroup.roleLeadPill")}</span>
          ) : (
            <button
              type="button"
              className="role-lead-switch-btn"
              onClick={() => setRoleLeads((prev) => ({ ...prev, [rk]: a.id }))}
            >
              {t("chat:createGroup.setRoleLeadBtn")}
            </button>
          )
        ) : undefined,
        avatar: <AgentAvatar emoji={a.avatar_emoji} color={a.avatar_color} size="sm" />,
        searchText: `${a.name} ${roleLabel} ${a.title} ${a.personality} ${a.provider}`,
      };
    });
  }, [agents, defaultAdminId, selectedIds, selectedRoleCounts, effectiveRoleLeads, t]);

  const previewMembers = useMemo(
    () =>
      selectedIds
        .map((id) => agents.find((a) => a.id === id))
        .filter(Boolean)
        .map((a) => ({
          ...a!,
          room_nickname: "",
          display_name: a!.name,
          last_seen_msg_id: 0,
          session: {
            provider_session_id: "",
            fork_from_session_id: "",
            turn_count: 0,
            status: "idle",
            last_error: "",
          },
        })),
    [selectedIds, agents]
  );

  const submit = async () => {
    if (mode === "group" && !selectedIds.length) return;
    setCreating(true);
    try {
      let room;
      if (mode === "chief") {
        const chosenWsName = workspaces.find((w) => w.id === workspaceId)?.name || "";
        const finalName =
          name.trim() ||
          (chosenWsName ? `${chosenWsName} · ${t("chat:chief.name")}` : t("chat:createGroup.chiefDefaultName"));
        room = await ipc.createRoom({
          name: finalName,
          kind: "group",
          chat_mode: "chief",
          workspace_id: workspaceId,
          member_ids: [],
          auto_relay: true,
          admin_enabled: true,
          admin_agent_id: defaultAdminId || agents[0]?.id || "",
        });
      } else {
        const autoName = previewMembers
          .filter((m) => m.id !== defaultAdminId)
          .slice(0, 3)
          .map((m) => m.name)
          .join(" · ");
        const finalName =
          name.trim() || autoName || previewMembers[0]?.name || t("common:labels.defaultGroup");
        room = await ipc.createRoom({
          name: finalName,
          kind: "group",
          chat_mode: "group",
          workspace_id: workspaceId,
          member_ids: selectedIds,
          role_leads: effectiveRoleLeads,
          auto_relay: autoRelay,
          max_hops: Math.max(0, Number(maxHops || 0)),
          avatar_url: avatarUrl,
          admin_enabled: true,
          admin_agent_id: defaultAdminId || selectedIds[0],
        });
      }
      toast(t("chat:createGroup.created", { name: room.name }));
      onClose();
      setTab("messages");
      await selectRoom(room.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setCreating(false);
    }
  };

  return (
    <Modal
      title={t("chat:createGroup.modalTitle")}
      size={mode === "chief" ? "default" : "wide"}
      flushBody
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-tour="group-submit-btn"
            disabled={(mode === "group" && selectedIds.length === 0) || creating}
            onClick={() => void submit()}
          >
            {mode === "chief"
              ? t("chat:createGroup.chiefSubmit")
              : t("chat:createGroup.submit", { count: selectedIds.length })}
          </button>
        </>
      }
    >
      <div className="new-chat-mode-bar">
        <button
          type="button"
          className={`new-chat-mode-tab ${mode === "chief" ? "active" : ""}`}
          onClick={() => setMode("chief")}
        >
          <span className="chief-mini-mark" aria-hidden="true">
            {t("chat:chief.shortMark")}
          </span>
          <span>{t("chat:createGroup.modeChief")}</span>
        </button>
        <button
          type="button"
          className={`new-chat-mode-tab ${mode === "group" ? "active" : ""}`}
          onClick={() => setMode("group")}
        >
          <span>{t("chat:createGroup.modeGroup")}</span>
        </button>
      </div>

      {mode === "chief" ? (
        <div className="new-chat-chief-body" data-tour="group-field-meta">
          <div className="new-chat-chief-hero">
            <div className="chief-avatar-badge" aria-hidden="true">
              {t("chat:chief.shortMark")}
            </div>
            <div>
              <h3>{t("chat:createGroup.chiefCardTitle")}</h3>
              <p>{t("chat:createGroup.chiefCardDesc")}</p>
            </div>
          </div>

          <div className="field">
            <label>{t("chat:createGroup.workspaceLabel")}</label>
            <Select
              value={workspaceId}
              onChange={setWorkspaceId}
              options={workspaceOptions}
            />
          </div>

          <div className="field">
            <label>{t("chat:createGroup.chiefTopicLabel")}</label>
            <input
              type="text"
              value={name}
              placeholder={t("chat:createGroup.chiefTopicPlaceholder")}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  void submit();
                }
              }}
            />
          </div>

          <div className="new-chat-chief-pool" data-tour="group-field-members">
            <span className="apps-status-dot is-ok" aria-hidden="true" />
            <span>
              {t("chat:createGroup.chiefPoolSummary", {
                count: specialistPoolCount > 0 ? specialistPoolCount : agents.length,
              })}
            </span>
          </div>
        </div>
      ) : (
        <>
          <div
            data-tour="group-field-meta"
            style={{
              padding: "14px 18px",
              borderBottom: "1px solid var(--border)",
              display: "flex",
              flexDirection: "column",
              gap: 10,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
              <div
                style={{ cursor: "pointer" }}
                title={t("chat:drawer.uploadAvatar")}
                onClick={() => avatarFileRef.current?.click()}
              >
                <RoomAvatar
                  room={{
                    kind: "group",
                    avatar_url: avatarUrl,
                    avatar_emoji: "",
                    avatar_color: "",
                    members: previewMembers,
                  }}
                  size="lg"
                />
              </div>
              <input
                ref={avatarFileRef}
                type="file"
                accept="image/*"
                className="hidden"
                onChange={(e) => {
                  const f = e.target.files?.[0];
                  if (f) void handleUploadAvatar(f);
                  e.target.value = "";
                }}
              />
              <div style={{ flex: 1, display: "flex", flexDirection: "column", gap: 8 }}>
                <div className="field">
                  <input
                    type="text"
                    value={name}
                    placeholder={t("chat:createGroup.namePlaceholder")}
                    onChange={(e) => setName(e.target.value)}
                  />
                </div>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: 12,
                    flexWrap: "wrap",
                    fontSize: 12.5,
                  }}
                >
                  <label className="inline-check">
                    <input
                      type="checkbox"
                      checked={autoRelay}
                      onChange={(e) => setAutoRelay(e.target.checked)}
                    />
                    <span>{t("chat:createGroup.autoRelay")}</span>
                  </label>
                  <span
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 5,
                      color: "var(--text-sub)",
                    }}
                  >
                    <span>{t("chat:createGroup.maxHops")}</span>
                    <input
                      type="number"
                      min={0}
                      max={50}
                      value={maxHops}
                      placeholder={t("chat:drawer.unlimited")}
                      style={{
                        width: 64,
                        height: 26,
                        border: "1px solid var(--border)",
                        borderRadius: 6,
                        padding: "0 8px",
                      }}
                      onChange={(e) => setMaxHops(e.target.value)}
                    />
                  </span>
                  <span
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 5,
                      color: "var(--text-sub)",
                    }}
                  >
                    <span>{t("chat:createGroup.workspaceLabel")}</span>
                    <Select
                      size="sm"
                      value={workspaceId}
                      onChange={setWorkspaceId}
                      style={{ width: 148 }}
                      options={workspaceOptions}
                    />
                  </span>
                  <div
                    style={{
                      marginLeft: "auto",
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 6,
                    }}
                  >
                    <button
                      type="button"
                      className="ws-add-btn"
                      onClick={() => avatarFileRef.current?.click()}
                    >
                      {t("chat:drawer.uploadAvatar")}
                    </button>
                    {avatarUrl && (
                      <button
                        type="button"
                        className="ws-add-btn"
                        style={{ color: "var(--text-muted)" }}
                        onClick={() => setAvatarUrl("")}
                      >
                        {t("chat:drawer.clearAvatar")}
                      </button>
                    )}
                  </div>
                </div>
              </div>
            </div>
          </div>

          <div className="role-cap-notice-bar">
            {t("chat:createGroup.roleCapHint", { max: MAX_MEMBERS_PER_ROLE })}
          </div>

          <DualPanePicker
            dataTour="group-field-members"
            options={options}
            selectedIds={selectedIds}
            onChange={setSelectedIds}
            onSelectAllVisible={handleSelectAllVisible}
            searchPlaceholder={t("chat:createGroup.searchPlaceholder")}
            selectedHeading={(c) => t("chat:createGroup.selectedTitle", { count: c })}
          />
        </>
      )}
    </Modal>
  );
};
