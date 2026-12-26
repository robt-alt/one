import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { remoteApi } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import { Modal } from "@/shared/ui/Modal";

interface JoinClusterModalProps {
  defaultNodeName: string;
  onClose: () => void;
}

/**
 * Beginner-friendly single-paste modal allowing a secondary desktop One app to join a main
 * Hub computer's cluster with zero terminal commands.
 */
export const JoinClusterModal: React.FC<JoinClusterModalProps> = ({
  defaultNodeName,
  onClose,
}) => {
  const { t } = useTranslation(["settings", "common"]);
  const setRemoteEdgeStatus = useAppStore((s) => s.setRemoteEdgeStatus);
  const toast = useAppStore((s) => s.toast);
  const ime = useImeInput();

  const [invite, setInvite] = useState("");
  const [nodeName, setNodeName] = useState(defaultNodeName);
  const [submitting, setSubmitting] = useState(false);
  const [errorText, setErrorText] = useState("");

  const handleJoin = async () => {
    const cleanInvite = invite.trim();
    if (!cleanInvite) return;
    setSubmitting(true);
    setErrorText("");
    try {
      const nextStatus = await remoteApi.joinHubCluster({
        invite: cleanInvite,
        node_name: nodeName.trim() || undefined,
      });
      setRemoteEdgeStatus(nextStatus);
      toast(t("settings:remote.joinSuccessToast"));
      onClose();
    } catch (e) {
      setErrorText((e as Error).message);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      title={t("settings:remote.joinModalTitle")}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" disabled={submitting} onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={submitting || !invite.trim()}
            onClick={() => void handleJoin()}
          >
            {submitting
              ? t("settings:remote.joinModalJoiningBtn")
              : t("settings:remote.joinModalSubmitBtn")}
          </button>
        </>
      }
    >
      <div className="remote-join-modal-desc">{t("settings:remote.joinModalDesc")}</div>

      <div className="field">
        <label className="field-label-text" htmlFor="one-cluster-invite-input">
          {t("settings:remote.joinModalInviteLabel")}
        </label>
        <textarea
          id="one-cluster-invite-input"
          rows={3}
          autoFocus
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          value={invite}
          placeholder={t("settings:remote.joinModalInvitePlaceholder")}
          onChange={(e) => {
            setInvite(e.target.value);
            if (errorText) setErrorText("");
          }}
          onCompositionStart={ime.onCompositionStart}
          onCompositionEnd={ime.onCompositionEnd}
        />
      </div>

      <div className="field">
        <label className="field-label-text" htmlFor="one-cluster-node-name">
          {t("settings:remote.joinModalNameLabel")}
        </label>
        <input
          id="one-cluster-node-name"
          type="text"
          value={nodeName}
          placeholder={t("settings:remote.joinModalNamePlaceholder")}
          onChange={(e) => setNodeName(e.target.value)}
          onCompositionStart={ime.onCompositionStart}
          onCompositionEnd={ime.onCompositionEnd}
        />
      </div>

      {errorText && (
        <div className="remote-error-box" role="alert">
          {errorText}
        </div>
      )}
    </Modal>
  );
};
