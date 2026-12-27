import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { Modal } from "@/shared/ui/Modal";
import { UsageTelemetryCard } from "@/features/chat/UsageTelemetryPopover";
import { getAgentRoleLabel, normalizeAgentRoleKey } from "@/shared/utils/agentRoles";

interface MemberDetailModalProps {
  roomId: string;
  agentId: string;
  onClose: () => void;
}

export const MemberDetailModal: React.FC<MemberDetailModalProps> = ({
  roomId,
  agentId,
  onClose,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);
  const openDmWithAgent = useAppStore((s) => s.openDmWithAgent);
  const setTab = useAppStore((s) => s.setTab);
  const selectAgent = useAppStore((s) => s.selectAgent);
  const toast = useAppStore((s) => s.toast);

  const room = rooms.find((r) => r.id === roomId);
  const member = room?.members.find((m) => m.id === agentId);
  const [nickname, setNickname] = useState(member?.room_nickname || "");

  const saveNick = async () => {
    if (!room || !member) return;
    try {
      const clean = nickname.trim();
      await ipc.setMemberNickname(room.id, member.id, clean);
      toast(
        clean
          ? t("chat:memberModal.nickSaved", { nick: clean })
          : t("chat:memberModal.nickCleared", { name: member.name })
      );
      onClose();
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const ime = useImeInput(() => {
    void saveNick();
  });

  if (!room || !member) return null;

  const isAdmin = room.admin_agent_id === member.id;
  const isProtectedAdmin = isAdmin || member.id === defaultAdminId;
  const sid = member.session?.provider_session_id;
  const memberRoleKey = normalizeAgentRoleKey(member.title);
  const memberRoleLabel = getAgentRoleLabel(member.title, t);
  const sameRoleCount =
    room.kind === "group" && !room.parent_room_id && !isAdmin
      ? room.members.filter(
          (m) => m.id !== room.admin_agent_id && normalizeAgentRoleKey(m.title) === memberRoleKey
        ).length
      : 0;

  return (
    <Modal
      title={t("chat:memberModal.title")}
      size="compact"
      onClose={onClose}
      footer={
        <>
          {((room.kind === "group" && !isProtectedAdmin) || room.kind === "self") && (
            <button
              type="button"
              className="btn btn-danger-ghost btn-footer-left"
              onClick={async () => {
                try {
                  await ipc.removeRoomMember(room.id, member.id);
                  toast(t("chat:memberModal.removed", { name: member.name }));
                  onClose();
                } catch (e) {
                  toast((e as Error).message);
                }
              }}
            >
              {t("chat:memberModal.removeMember")}
            </button>
          )}
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.close")}
          </button>
        </>
      }
    >
      <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
        <AgentAvatar emoji={member.avatar_emoji} color={member.avatar_color} size="lg" />
        <div style={{ minWidth: 0, flex: 1 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <strong style={{ fontSize: 15.5 }}>{member.display_name}</strong>
            <span className="badge provider">{member.provider}</span>
          </div>
          <div style={{ fontSize: 12.5, color: "var(--text-sub)", marginTop: 4 }}>
            {[getAgentRoleLabel(member.title, t), member.personality].filter(Boolean).join(" · ")}
          </div>
        </div>
      </div>

      {member.role_prompt && (
        <div
          style={{
            background: "var(--bg-side)",
            border: "1px solid var(--border)",
            borderRadius: 10,
            padding: "10px 12px",
            fontSize: 12.5,
            lineHeight: 1.55,
            color: "var(--text-sub)",
          }}
        >
          {member.role_prompt.slice(0, 200)}
          {member.role_prompt.length > 200 ? "…" : ""}
        </div>
      )}

      <div
        style={{
          display: "grid",
          gridTemplateColumns:
            room.kind === "group" || room.kind === "self" ? "repeat(3, 1fr)" : "repeat(2, 1fr)",
          gap: 8,
        }}
      >
        {(room.kind === "group" || room.kind === "self") && (
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void openDmWithAgent(member.id, room.workspace_id)}
          >
            {t("chat:memberModal.startDm")}
          </button>
        )}
        <button
          type="button"
          className="btn"
          onClick={async () => {
            try {
              await ipc.triggerMember(room.id, member.id);
              toast(t("chat:memberModal.woken", { name: member.display_name }));
              onClose();
            } catch (e) {
              toast((e as Error).message);
            }
          }}
        >
          {t("chat:memberModal.wake")}
        </button>
        <button
          type="button"
          className="btn"
          onClick={() => {
            selectAgent(member.id);
            setTab("contacts");
            onClose();
          }}
        >
          {t("chat:memberModal.viewProfile")}
        </button>
      </div>

      {(room.kind === "group" || room.kind === "self") && (
        <div className="field">
          <div className="drawer-label">
            <span>{t("chat:memberModal.nicknameLabel")}</span>
            <span className="drawer-label-hint">{t("chat:memberModal.nicknameHint")}</span>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <input
              type="text"
              style={{ flex: 1 }}
              value={nickname}
              placeholder={t("chat:memberModal.nicknamePlaceholder", { name: member.name })}
              onChange={(e) => setNickname(e.target.value)}
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onKeyDown={ime.onKeyDown}
            />
            <button type="button" className="btn" onClick={() => void saveNick()}>
              {t("common:actions.save")}
            </button>
          </div>
        </div>
      )}

      {room.kind === "group" && !room.parent_room_id && !isAdmin && sameRoleCount >= 2 && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            paddingTop: 6,
            borderTop: "1px solid var(--border)",
          }}
        >
          <div>
            <div style={{ fontSize: 13, fontWeight: 600 }}>
              {t("chat:memberModal.roleLeadSection")}
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
              {t("chat:memberModal.roleLeadHint")}
            </div>
          </div>
          {member.is_role_lead ? (
            <span className="role-lead-pill">★ {t("chat:memberModal.isCurrentRoleLead")}</span>
          ) : (
            <button
              type="button"
              className="btn btn-sm"
              onClick={async () => {
                try {
                  await ipc.setRoomRoleLead(room.id, member.id);
                  toast(
                    t("chat:memberModal.setRoleLeadDone", {
                      name: member.display_name,
                      role: memberRoleLabel,
                    })
                  );
                  onClose();
                } catch (e) {
                  toast((e as Error).message);
                }
              }}
            >
              {t("chat:memberModal.setAsRoleLead")}
            </button>
          )}
        </div>
      )}

      {room.kind === "group" && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            paddingTop: 6,
            borderTop: "1px solid var(--border)",
          }}
        >
          <div>
            <div style={{ fontSize: 13, fontWeight: 600 }}>{t("chat:memberModal.adminSection")}</div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
              {t("chat:memberModal.adminHint")}
            </div>
          </div>
          {isAdmin ? (
            <span className="badge admin-gold">{t("chat:memberModal.isCurrentAdmin")}</span>
          ) : (
            <button
              type="button"
              className="btn btn-sm"
              onClick={async () => {
                try {
                  await ipc.updateRoom(room.id, { admin_enabled: true, admin_agent_id: member.id });
                  toast(t("chat:memberModal.setAdminDone", { name: member.display_name }));
                  onClose();
                } catch (e) {
                  toast((e as Error).message);
                }
              }}
            >
              {t("chat:memberModal.setAsAdmin")}
            </button>
          )}
        </div>
      )}

      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          paddingTop: 10,
          borderTop: "1px solid var(--border)",
        }}
      >
        <div>
          <div style={{ fontSize: 13, fontWeight: 600 }}>{t("chat:memberModal.sessionSection")}</div>
          <div style={{ fontSize: 11.5, color: "var(--text-sub)", marginTop: 2 }}>
            {sid
              ? t("chat:memberModal.sessionStats", {
                  sid: sid.slice(0, 8),
                  turns: member.session.turn_count,
                })
              : t("chat:memberModal.sessionFresh")}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
            {t("chat:memberModal.sessionHint")}
          </div>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
          {room.kind === "group" && !isAdmin && (
            <button
              type="button"
              className="btn btn-sm"
              title={t("chat:memberModal.rolloverWithMemoryTip")}
              onClick={async () => {
                try {
                  await ipc.rolloverMemberSessionWithMemory(room.id, member.id);
                  toast(t("chat:memberModal.rolloverDone", { name: member.display_name }));
                  onClose();
                } catch (e) {
                  toast((e as Error).message);
                }
              }}
            >
              {t("chat:memberModal.rolloverWithMemory")}
            </button>
          )}
          <button
            type="button"
            className="btn btn-sm"
            onClick={async () => {
              try {
                await ipc.resetMemberSession(room.id, member.id);
                toast(t("chat:memberModal.resetDone", { name: member.display_name }));
                onClose();
              } catch (e) {
                toast((e as Error).message);
              }
            }}
          >
            {t("chat:memberModal.resetSession")}
          </button>
        </div>
      </div>
      {member.session?.session_usage && (
        <div style={{ marginTop: 10 }}>
          <UsageTelemetryCard sessionUsage={member.session.session_usage} compact />
        </div>
      )}
    </Modal>
  );
};
