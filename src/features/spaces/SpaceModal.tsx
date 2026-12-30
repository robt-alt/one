import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { getSpaceDisplayName } from "@/features/spaces/spaceUtils";
import type { Space } from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";

interface SpaceModalProps {
  existing: Space | null;
  onClose: () => void;
}

export const SpaceModal: React.FC<SpaceModalProps> = ({ existing, onClose }) => {
  const { t } = useTranslation("common");
  const createSpace = useAppStore((s) => s.createSpace);
  const updateSpace = useAppStore((s) => s.updateSpace);
  const deleteSpace = useAppStore((s) => s.deleteSpace);
  const spaceSummaries = useAppStore((s) => s.spaceSummaries);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const isEdit = Boolean(existing);
  const [name, setName] = useState(
    existing ? getSpaceDisplayName(existing, t("spaces.defaultName")) : ""
  );
  const [saving, setSaving] = useState(false);

  const existingSummary = useMemo(
    () => (existing ? spaceSummaries.find((s) => s.space_id === existing.id) || null : null),
    [existing, spaceSummaries]
  );

  const handleSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    const cleanName = name.trim();
    if (!cleanName) {
      toast(t("spaces.nameRequiredToast"));
      return;
    }
    setSaving(true);
    try {
      if (existing) {
        await updateSpace(existing.id, { name: cleanName });
        toast(t("spaces.updatedToast", { name: cleanName }));
      } else {
        await createSpace({ name: cleanName }, true);
        toast(t("spaces.createdToast", { name: cleanName }));
      }
      onClose();
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleRequestDelete = () => {
    if (!existing || existing.is_default) return;
    const displayName = getSpaceDisplayName(existing, t("spaces.defaultName"));
    const projCount = existingSummary?.project_count ?? 1;
    const roomCount = existingSummary?.room_count ?? 0;
    const orderCount = existingSummary?.work_order_count ?? 0;
    const docCount = existingSummary?.doc_count ?? 0;
    openModal({
      type: "confirm",
      title: t("spaces.deleteConfirmTitle", { name: displayName }),
      message: t("spaces.deleteConfirmDesc", {
        projects: projCount,
        rooms: roomCount,
        tasks: orderCount,
        docs: docCount,
      }),
      danger: true,
      confirmLabel: t("spaces.deleteConfirmBtn"),
      onConfirm: async () => {
        await deleteSpace(existing.id);
        toast(t("spaces.deletedToast", { name: displayName }));
      },
    });
  };

  return (
    <Modal
      title={isEdit ? t("spaces.editModalTitle") : t("spaces.createModalTitle")}
      size="compact"
      onClose={onClose}
      footer={
        <div className="space-modal-foot">
          <div>
            {existing && !existing.is_default && (
              <button
                type="button"
                className="btn space-modal-delete-btn"
                disabled={saving}
                onClick={handleRequestDelete}
              >
                {t("spaces.deleteBtn")}
              </button>
            )}
          </div>
          <div className="space-modal-foot-right">
            <button type="button" className="btn" disabled={saving} onClick={onClose}>
              {t("actions.cancel")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={saving || !name.trim()}
              onClick={() => void handleSubmit()}
            >
              {saving
                ? t("spaces.savingBtn")
                : isEdit
                  ? t("actions.save")
                  : t("spaces.createSubmitBtn")}
            </button>
          </div>
        </div>
      }
    >
      <form className="space-modal-form" onSubmit={(e) => void handleSubmit(e)}>
        <input
          type="text"
          className="space-modal-name-input"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder={t("spaces.namePlaceholder")}
          autoFocus
          maxLength={40}
        />

        <p className="space-isolation-note">{t("spaces.isolationBoundaryNote")}</p>
      </form>
    </Modal>
  );
};
