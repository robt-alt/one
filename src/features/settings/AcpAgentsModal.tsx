import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { AcpAgentConfig } from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";

interface AcpAgentsModalProps {
  onClose: () => void;
}

function parseArgsInput(raw: string): string[] {
  const out: string[] = [];
  let cur = "";
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (quote) {
      if (ch === quote) {
        quote = null;
      } else {
        cur += ch;
      }
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (cur) {
        out.push(cur);
        cur = "";
      }
    } else {
      cur += ch;
    }
  }
  if (cur) out.push(cur);
  return out;
}

function formatArgsInput(args: string[]): string {
  return args.map((arg) => (/\s/.test(arg) ? `"${arg}"` : arg)).join(" ");
}

export const AcpAgentsModal: React.FC<AcpAgentsModalProps> = ({ onClose }) => {
  const { t } = useTranslation(["settings", "common"]);
  const settings = useAppStore((s) => s.settings);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const toast = useAppStore((s) => s.toast);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const [command, setCommand] = useState("");
  const [argsText, setArgsText] = useState("");
  const [saving, setSaving] = useState(false);

  const items: AcpAgentConfig[] = settings.acp_agents || [];

  const resetForm = () => {
    setEditingId(null);
    setLabel("");
    setCommand("");
    setArgsText("");
  };

  const startEdit = (item: AcpAgentConfig) => {
    setEditingId(item.id);
    setLabel(item.label);
    setCommand(item.command);
    setArgsText(formatArgsInput(item.args || []));
  };

  const handleSubmit = async () => {
    const cleanCmd = command.trim();
    if (!cleanCmd) {
      toast(t("settings:acp.commandRequired"));
      return;
    }
    const cleanLabel = label.trim() || cleanCmd;
    const parsedArgs = parseArgsInput(argsText);

    let next: AcpAgentConfig[];
    if (editingId) {
      next = items.map((item) =>
        item.id === editingId
          ? { ...item, label: cleanLabel, command: cleanCmd, args: parsedArgs }
          : item
      );
    } else {
      const slug =
        cleanLabel
          .toLowerCase()
          .replace(/[^a-z0-9]+/g, "-")
          .replace(/^-+|-+$/g, "") || `acp-${Date.now()}`;
      const uniqueId = items.some((x) => x.id === slug) ? `${slug}-${items.length + 1}` : slug;
      next = [
        ...items,
        {
          id: uniqueId,
          label: cleanLabel,
          command: cleanCmd,
          args: parsedArgs,
        },
      ];
    }

    setSaving(true);
    try {
      await ipc.updateSettings({ acp_agents: next });
      await refreshProviders();
      toast(
        editingId
          ? t("settings:acp.updatedToast", { name: cleanLabel })
          : t("settings:acp.addedToast", { name: cleanLabel })
      );
      resetForm();
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (id: string, name: string) => {
    const next = items.filter((item) => item.id !== id);
    setSaving(true);
    try {
      await ipc.updateSettings({ acp_agents: next });
      await refreshProviders();
      if (editingId === id) {
        resetForm();
      }
      toast(t("settings:acp.removedToast", { name }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={editingId ? t("settings:acp.editModalTitle") : t("settings:acp.addModalTitle")}
      onClose={saving ? () => undefined : onClose}
      footer={
        <>
          {editingId && (
            <button type="button" className="btn" disabled={saving} onClick={resetForm}>
              {t("settings:acp.cancelEditBtn")}
            </button>
          )}
          <button type="button" className="btn" disabled={saving} onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={saving || !command.trim()}
            onClick={() => void handleSubmit()}
          >
            {editingId ? t("common:actions.save") : t("common:actions.confirm")}
          </button>
        </>
      }
    >
      <div style={{ fontSize: 12.5, color: "var(--text-sub)", lineHeight: 1.5 }}>
        {t("settings:acp.desc")}
      </div>

      {items.length > 0 && (
        <div className="field">
          <label className="field-label-text">{t("settings:acp.configuredListLabel")}</label>
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {items.map((item) => (
              <div key={item.id} className="item-card" style={{ padding: "10px 12px" }}>
                <div className="item-card-head">
                  <span className="item-card-title">🔌 {item.label}</span>
                  <div style={{ display: "flex", gap: 6 }}>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={saving}
                      onClick={() => startEdit(item)}
                    >
                      {t("common:actions.edit")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={saving}
                      onClick={() => void handleDelete(item.id, item.label)}
                    >
                      {t("common:actions.delete")}
                    </button>
                  </div>
                </div>
                <div
                  style={{
                    fontSize: 11.5,
                    fontFamily: "var(--font-mono)",
                    color: "var(--text-muted)",
                    wordBreak: "break-all",
                  }}
                >
                  {[item.command, ...item.args].join(" ")}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      <div className="field">
        <label className="field-label-text">{t("settings:acp.nameLabel")}</label>
        <input
          type="text"
          value={label}
          placeholder={t("settings:acp.namePlaceholder")}
          onChange={(e) => setLabel(e.target.value)}
        />
      </div>

      <div className="field">
        <label className="field-label-text">{t("settings:acp.commandLabel")}</label>
        <input
          type="text"
          value={command}
          placeholder={t("settings:acp.commandPlaceholder")}
          onChange={(e) => setCommand(e.target.value)}
        />
      </div>

      <div className="field">
        <label className="field-label-text">{t("settings:acp.argsLabel")}</label>
        <input
          type="text"
          value={argsText}
          placeholder={t("settings:acp.argsPlaceholder")}
          onChange={(e) => setArgsText(e.target.value)}
        />
      </div>
    </Modal>
  );
};
