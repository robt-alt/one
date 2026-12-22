import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { DualPanePicker, type PickerOption } from "@/shared/ui/DualPanePicker";
import { Modal } from "@/shared/ui/Modal";
import {
  getAgentRoleLabel,
  MAX_MEMBERS_PER_ROLE,
  normalizeAgentRoleKey,
  selectIdsWithinRoleCap,
} from "@/shared/utils/agentRoles";

interface AddMembersModalProps {
  roomId: string;
  onClose: () => void;
}

export const AddMembersModal: React.FC<AddMembersModalProps> = ({ roomId, onClose }) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const agents = useAppStore((s) => s.agents);
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);
  const toast = useAppStore((s) => s.toast);

  const room = rooms.find((r) => r.id === roomId);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);

  const isMainGroup = Boolean(room && room.kind === "group" && !room.parent_room_id);
  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);

  const roleCounts = useMemo(() => {
    const counts = new Map<string, number>();
    if (!room || !isMainGroup) return counts;
    for (const m of room.members) {
      if (room.admin_agent_id && m.id === room.admin_agent_id) continue;
      const rk = normalizeAgentRoleKey(m.title);
      counts.set(rk, (counts.get(rk) || 0) + 1);
    }
    for (const id of selectedIds) {
      if (room.admin_agent_id && id === room.admin_agent_id) continue;
      const ag = agentById.get(id);
      if (!ag) continue;
      const rk = normalizeAgentRoleKey(ag.title);
      counts.set(rk, (counts.get(rk) || 0) + 1);
    }
    return counts;
  }, [room, isMainGroup, selectedIds, agentById]);

  const handleSelectAllVisible = (visibleOptions: PickerOption[]) => {
    setSelectedIds(
      selectIdsWithinRoleCap(
        selectedIds,
        visibleOptions.map((o) => o.id),
        agentById,
        roleCounts,
        { enforceCap: isMainGroup, exemptAgentId: room?.admin_agent_id }
      )
    );
  };

  const options: PickerOption[] = useMemo(() => {
    if (!room) return [];
    const existing = new Set(room.members.map((m) => m.id));
    const selectedSet = new Set(selectedIds);
    return agents
      .filter(
        (a) =>
          !existing.has(a.id) &&
          !(room.kind === "self" && defaultAdminId && a.id === defaultAdminId)
      )
      .map((a) => {
        const rk = normalizeAgentRoleKey(a.title);
        const roleLabel = getAgentRoleLabel(a.title, t);
        const isChecked = selectedSet.has(a.id);
        const isRoleFull =
          isMainGroup &&
          !isChecked &&
          (!room.admin_agent_id || a.id !== room.admin_agent_id) &&
          (roleCounts.get(rk) || 0) >= MAX_MEMBERS_PER_ROLE;
        return {
          id: a.id,
          name: a.name,
          subtitle: [roleLabel, a.personality, a.provider].filter(Boolean).join(" · "),
          category: a.provider,
          disabled: isRoleFull,
          disabledBadge: isRoleFull
            ? t("chat:createGroup.roleFullBadge", { max: MAX_MEMBERS_PER_ROLE })
            : undefined,
          disabledTip: isRoleFull
            ? t("chat:createGroup.roleFullTip", { max: MAX_MEMBERS_PER_ROLE, role: roleLabel })
            : undefined,
          avatar: <AgentAvatar emoji={a.avatar_emoji} color={a.avatar_color} size="sm" />,
          searchText: `${a.name} ${roleLabel} ${a.title} ${a.personality} ${a.provider}`,
        };
      });
  }, [room, agents, defaultAdminId, isMainGroup, selectedIds, roleCounts, t]);

  const submit = async () => {
    if (!selectedIds.length) return;
    setSaving(true);
    try {
      for (const id of selectedIds) {
        await ipc.addRoomMember(roomId, id);
      }
      toast(t("chat:addMembers.added", { count: selectedIds.length }));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={t("chat:addMembers.title")}
      subtitle={room?.name}
      size="wide"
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
            disabled={selectedIds.length === 0 || saving}
            onClick={() => void submit()}
          >
            {t("chat:addMembers.submit", { count: selectedIds.length })}
          </button>
        </>
      }
    >
      <DualPanePicker
        options={options}
        selectedIds={selectedIds}
        onChange={setSelectedIds}
        onSelectAllVisible={handleSelectAllVisible}
        searchPlaceholder={t("chat:addMembers.searchPlaceholder")}
        selectedHeading={(c) => t("chat:addMembers.selectedTitle", { count: c })}
        emptyText={t("chat:addMembers.noAvailable")}
      />
    </Modal>
  );
};
