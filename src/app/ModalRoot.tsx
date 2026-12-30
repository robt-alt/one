import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AddMembersModal } from "@/features/chat/AddMembersModal";
import { KeyboardShortcutsModal } from "@/features/auth/KeyboardShortcutsModal";
import { CreateGroupModal } from "@/features/chat/CreateGroupModal";
import { MemberDetailModal } from "@/features/chat/MemberDetailModal";
import { PromoteRoomDocModal } from "@/features/chat/PromoteRoomDocModal";
import { TopicDetailModal } from "@/features/chat/TopicDetailModal";
import { UserProfileModal } from "@/features/chat/UserProfileModal";
import { AgentModal } from "@/features/contacts/AgentModal";
import { AgentTemplateModal } from "@/features/contacts/AgentTemplateModal";
import { HumanTeamModal } from "@/features/contacts/HumanTeamMemberModal";
import { ImportHarnessModal } from "@/features/importer/ImportHarnessModal";
import { AdminOnboardingModal } from "@/features/onboarding/AdminOnboardingModal";
import { ProjectDocModal } from "@/features/projectSpace/ProjectDocModal";
import { MemoryModal, SkillModal } from "@/features/vault/VaultModals";
import { CreateWorkOrderModal } from "@/features/work/CreateWorkOrderModal";
import { WorkspaceModal } from "@/features/workspaces/WorkspaceModal";
import { SpaceModal } from "@/features/spaces/SpaceModal";
import { Modal } from "@/shared/ui/Modal";

interface ConfirmModalProps {
  title: string;
  message: string;
  danger?: boolean;
  confirmLabel?: string;
  onConfirm: () => Promise<void> | void;
  onClose: () => void;
}

const ConfirmModal: React.FC<ConfirmModalProps> = ({
  title,
  message,
  danger,
  confirmLabel,
  onConfirm,
  onClose,
}) => {
  const { t } = useTranslation("common");
  const toast = useAppStore((s) => s.toast);
  const [busy, setBusy] = useState(false);

  const handleConfirm = async () => {
    setBusy(true);
    try {
      await onConfirm();
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title={title}
      size="compact"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" disabled={busy} onClick={onClose}>
            {t("actions.cancel")}
          </button>
          <button
            type="button"
            className={`btn ${danger ? "btn-primary" : "btn-primary"}`}
            style={
              danger
                ? {
                    background: "var(--danger)",
                    borderColor: "var(--danger)",
                    color: "#fff",
                  }
                : undefined
            }
            disabled={busy}
            onClick={() => void handleConfirm()}
          >
            {confirmLabel || t("actions.confirm")}
          </button>
        </>
      }
    >
      <div style={{ fontSize: 13.5, lineHeight: 1.65, color: "var(--text-main)" }}>
        {message}
      </div>
    </Modal>
  );
};

export const ModalRoot: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);

  if (!activeModal) return null;

  switch (activeModal.type) {
    case "space":
      return <SpaceModal existing={activeModal.existing} onClose={closeModal} />;
    case "workspace":
      return (
        <WorkspaceModal
          existing={activeModal.existing}
          initialParentId={activeModal.initialParentId}
          onClose={closeModal}
        />
      );
    case "projectDoc":
      return (
        <ProjectDocModal
          existing={activeModal.existing}
          workspaceId={activeModal.workspaceId}
          initialParentId={activeModal.initialParentId}
          initialNodeType={activeModal.initialNodeType}
          prefill={activeModal.prefill}
          onClose={closeModal}
        />
      );
    case "promoteRoomDoc":
      return (
        <PromoteRoomDocModal
          roomDoc={activeModal.roomDoc}
          room={activeModal.room}
          onClose={closeModal}
        />
      );
    case "agent":
      return <AgentModal existing={activeModal.existing} onClose={closeModal} />;
    case "agentTemplate":
      return <AgentTemplateModal onClose={closeModal} />;
    case "humanTeam":
      return (
        <HumanTeamModal
          existing={activeModal.existing}
          initialMode={activeModal.initialMode}
          onClose={closeModal}
        />
      );
    case "createGroup":
      return (
        <CreateGroupModal
          initialWorkspaceId={activeModal.initialWorkspaceId}
          onClose={closeModal}
        />
      );
    case "addMembers":
      return <AddMembersModal roomId={activeModal.roomId} onClose={closeModal} />;
    case "memberDetail":
      return (
        <MemberDetailModal
          roomId={activeModal.roomId}
          agentId={activeModal.agentId}
          onClose={closeModal}
        />
      );
    case "userProfile":
      return (
        <UserProfileModal
          roomId={activeModal.roomId}
          openDevices={activeModal.openDevices}
          onClose={closeModal}
        />
      );
    case "shortcuts":
      return <KeyboardShortcutsModal onClose={closeModal} />;
    case "importHarness":
      return <ImportHarnessModal onClose={closeModal} />;
    case "memory":
      return (
        <MemoryModal
          existing={activeModal.existing}
          prefill={activeModal.prefill}
          onClose={closeModal}
        />
      );
    case "skill":
      return <SkillModal existing={activeModal.existing} onClose={closeModal} />;
    case "topicDetail":
      return (
        <TopicDetailModal
          roomId={activeModal.roomId}
          topicId={activeModal.topicId}
          onClose={closeModal}
        />
      );
    case "adminOnboarding":
      return <AdminOnboardingModal onClose={closeModal} />;
    case "createWorkOrder":
      return <CreateWorkOrderModal prefill={activeModal.prefill} onClose={closeModal} />;
    case "confirm":
      return (
        <ConfirmModal
          title={activeModal.title}
          message={activeModal.message}
          danger={activeModal.danger}
          confirmLabel={activeModal.confirmLabel}
          onConfirm={activeModal.onConfirm}
          onClose={closeModal}
        />
      );
  }
};
