import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { ipc } from "@/shared/api/ipcClient";
import type { Message } from "@/shared/types/domain";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { Modal } from "@/shared/ui/Modal";
import { formatTimestamp } from "@/shared/utils/formatters";
import { formatMessageText } from "@/shared/utils/messageText";

interface TopicDetailModalProps {
  roomId: string;
  topicId: number;
  onClose: () => void;
}

export const TopicDetailModal: React.FC<TopicDetailModalProps> = ({
  roomId,
  topicId,
  onClose,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const [msgs, setMsgs] = useState<Message[]>([]);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    (async () => {
      try {
        const res = await ipc.getTopicMessages(roomId, topicId);
        if (active) setMsgs(res);
      } finally {
        if (active) setLoading(false);
      }
    })();
    return () => {
      active = false;
    };
  }, [roomId, topicId]);

  return (
    <Modal
      title={t("chat:topicModal.title", { id: topicId })}
      onClose={onClose}
      footer={
        <button type="button" className="btn" onClick={onClose}>
          {t("common:actions.close")}
        </button>
      }
    >
      {loading ? (
        <div className="empty-inline">{t("common:status.loading")}</div>
      ) : msgs.length === 0 ? (
        <div className="empty-inline">{t("chat:topicModal.empty")}</div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {msgs.map((m) => (
            <div
              key={m.id}
              style={{
                padding: "10px 12px",
                borderRadius: 10,
                background: m.sender_type === "user" ? "var(--bg-active)" : "var(--bg-side)",
                border: "1px solid var(--border)",
              }}
            >
              <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginBottom: 4 }}>
                <strong style={{ color: "var(--text-main)" }}>{m.sender_name}</strong> ·{" "}
                {formatTimestamp(m.created_at)}
              </div>
              <MarkdownView content={formatMessageText(m, t)} />
            </div>
          ))}
        </div>
      )}
    </Modal>
  );
};
