import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { DualPanePicker, type PickerOption } from "@/shared/ui/DualPanePicker";
import { Modal } from "@/shared/ui/Modal";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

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

  const options: PickerOption[] = useMemo(() => {
    if (!room) return [];
    const existing = new Set(room.members.map((m) => m.id));
    return agents
      .filter(
        (a) =>
          !existing.has(a.id) &&
          !(room.kind === "self" && defaultAdminId && a.id === defaultAdminId)
      )
      .map((a) => {
        const roleLabel = getAgentRoleLabel(a.title, t);
        return {
          id: a.id,
          name: a.name,
          subtitle: [roleLabel, a.personality, a.provider].filter(Boolean).join(" · "),
          category: a.provider,
          avatar: <AgentAvatar emoji={a.avatar_emoji} color={a.avatar_color} size="sm" />,
          searchText: `${a.name} ${roleLabel} ${a.title} ${a.personality} ${a.provider}`,
        };
      });
  }, [room, agents, defaultAdminId, t]);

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
        searchPlaceholder={t("chat:addMembers.searchPlaceholder")}
        selectedHeading={(c) => t("chat:addMembers.selectedTitle", { count: c })}
        emptyText={t("chat:addMembers.noAvailable")}
      />
    </Modal>
  );
};
