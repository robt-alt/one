import type React from "react";
import { useTranslation } from "react-i18next";
import { Modal } from "@/shared/ui/Modal";

interface KeyboardShortcutsModalProps {
  onClose: () => void;
}

const SHORTCUT_ITEMS = [
  { id: "globalSearch", keys: ["⌘", "K"] },
  { id: "navBack", keys: ["⌘", "["] },
  { id: "navForward", keys: ["⌘", "]"] },
  { id: "submitForm", keys: ["⌘", "Enter"] },
  { id: "dismiss", keys: ["Esc"] },
] as const;

export const KeyboardShortcutsModal: React.FC<KeyboardShortcutsModalProps> = ({ onClose }) => {
  const { t } = useTranslation("common");

  return (
    <Modal
      title={t("accountMenu.shortcutsTitle")}
      size="compact"
      onClose={onClose}
      footer={
        <button type="button" className="btn" onClick={onClose}>
          {t("actions.close")}
        </button>
      }
    >
      <div className="acct-shortcuts-list">
        {SHORTCUT_ITEMS.map((item) => (
          <div key={item.id} className="acct-shortcut-row">
            <span className="acct-shortcut-label">
              {t(`accountMenu.shortcutItems.${item.id}` as never)}
            </span>
            <span className="acct-shortcut-keys">
              {item.keys.map((k) => (
                <kbd key={k} className="acct-kbd">
                  {k}
                </kbd>
              ))}
            </span>
          </div>
        ))}
      </div>
    </Modal>
  );
};
