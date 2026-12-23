import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { Workspace } from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";
import { PathPickerTrigger } from "@/shared/ui/PathPickerTrigger";
import { Select } from "@/shared/ui/Select";
import { folderBaseName, normalizePath } from "@/shared/utils/media";
import {
  buildWorkspaceSelectOptions,
  getAncestorWorkspaceIds,
  getDescendantWorkspaceIds,
} from "@/shared/utils/workspaceTree";

interface WorkspaceModalProps {
  existing: Workspace | null;
  initialParentId?: string;
  onClose: () => void;
}

export const WorkspaceModal: React.FC<WorkspaceModalProps> = ({
  existing,
  initialParentId = "",
  onClose,
}) => {
  const { t } = useTranslation(["workspace", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const defaultWorkspace = useAppStore((s) => s.settings.default_workspace || s.defaultWorkspace);
  const expandWorkspaces = useAppStore((s) => s.expandWorkspaces);
  const toast = useAppStore((s) => s.toast);
  const openModal = useAppStore((s) => s.openModal);

  const defaultRoot = normalizePath(defaultWorkspace);
  const existingNorm = normalizePath(existing?.cwd);
  const initialSelected = existing
    ? existing.is_default
      ? existingNorm
      : existingNorm === defaultRoot
        ? ""
        : existingNorm
    : "";

  const [name, setName] = useState(existing?.name || "");
  const [parentId, setParentId] = useState(
    existing ? (existing.is_default ? "" : existing.parent_id || "") : initialParentId
  );
  const [selectedPath, setSelectedPath] = useState(initialSelected);
  const [autoFilledName, setAutoFilledName] = useState("");
  const [saving, setSaving] = useState(false);

  const parentOptions = useMemo(() => {
    const excludeIds = existing ? getDescendantWorkspaceIds(workspaces, existing.id) : new Set<string>();
    for (const w of workspaces) {
      if (w.is_default) excludeIds.add(w.id);
    }
    return [
      { value: "", label: t("workspace:parentRoot") },
      ...buildWorkspaceSelectOptions(workspaces, excludeIds),
    ];
  }, [workspaces, existing, t]);

  const { picking, pick } = useFolderPicker();

  const submit = async () => {
    const trimmed = name.trim();
    if (!trimmed) {
      toast(t("workspace:toast.nameRequired"));
      return;
    }
    setSaving(true);
    try {
      const cwd = existing?.is_default ? selectedPath || defaultRoot : selectedPath;
      const effectiveParent = existing?.is_default ? "" : parentId;
      if (existing) {
        await ipc.updateWorkspace(existing.id, {
          name: trimmed,
          cwd,
          description: existing.description,
          parent_id: effectiveParent,
        });
        toast(t("workspace:toast.updated", { name: trimmed }));
      } else {
        await ipc.createWorkspace({
          name: trimmed,
          cwd,
          parent_id: effectiveParent,
        });
        toast(t("workspace:toast.created", { name: trimmed }));
      }
      if (effectiveParent) {
        expandWorkspaces([effectiveParent, ...getAncestorWorkspaceIds(workspaces, effectiveParent)]);
      }
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const ime = useImeInput(() => {
    void submit();
  });

  const handlePickFolder = async () => {
    try {
      const picked = await pick(selectedPath || defaultRoot, t("workspace:pickProject"));
      if (picked) {
        const norm = normalizePath(picked);
        setSelectedPath(norm);
        if (!existing) {
          const cur = name.trim();
          if (!cur || cur === autoFilledName) {
            const base = folderBaseName(norm);
            setName(base);
            setAutoFilledName(base);
          }
        }
      }
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const isDefaultWs = Boolean(existing?.is_default);
  const triggerLabel = picking
    ? t("workspace:pickingFolder")
    : selectedPath
      ? folderBaseName(selectedPath)
      : isDefaultWs
        ? t("workspace:pickProject")
        : t("workspace:pickProjectOptional");
  const canClear = Boolean(selectedPath) && !picking && !isDefaultWs;

  const modalTitle = existing
    ? t("workspace:editTitle")
    : parentId
      ? t("workspace:createSubTitle")
      : t("workspace:createTitle");

  return (
    <Modal
      title={modalTitle}
      size="compact"
      flushBody
      onClose={onClose}
      footer={
        <>
          {existing && !existing.is_default && (
            <button
              type="button"
              className="btn btn-danger-ghost btn-footer-left"
              onClick={() =>
                openModal({
                  type: "confirm",
                  title: t("workspace:deleteBtn"),
                  message: t("workspace:deleteConfirm", { name: existing.name }),
                  danger: true,
                  confirmLabel: t("workspace:deleteBtn"),
                  onConfirm: async () => {
                    await ipc.deleteWorkspace(existing.id);
                    toast(t("workspace:toast.deleted", { name: existing.name }));
                  },
                })
              }
            >
              {t("workspace:deleteBtn")}
            </button>
          )}
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-tour="ws-submit-btn"
            disabled={saving}
            onClick={() => void submit()}
          >
            {existing ? t("common:actions.save") : t("workspace:createBtn")}
          </button>
        </>
      }
    >
      <div className="ws-modal-body">
        {!isDefaultWs && parentOptions.length > 1 && (
          <div className="field">
            <label className="field-label-text">{t("workspace:parentLabel")}</label>
            <Select value={parentId} onChange={setParentId} options={parentOptions} />
          </div>
        )}

        <div className="field" data-tour="ws-field-name">
          <label className="field-label-text" htmlFor="ws-name-input">
            {t("workspace:nameLabel")}
          </label>
          <input
            id="ws-name-input"
            type="text"
            value={name}
            autoFocus
            placeholder={t("workspace:namePlaceholder")}
            onChange={(e) => setName(e.target.value)}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
            onKeyDown={ime.onKeyDown}
          />
        </div>

        <div className="field" data-tour="ws-field-folder">
          <label className="field-label-text">
            {isDefaultWs ? t("workspace:projectLabel") : t("workspace:projectLabelOptional")}
          </label>
          <PathPickerTrigger
            kind="folder"
            label={triggerLabel}
            hasValue={Boolean(selectedPath)}
            title={selectedPath || undefined}
            disabled={picking}
            onPick={() => void handlePickFolder()}
            canClear={Boolean(canClear)}
            clearTitle={t("workspace:clearProject")}
            onClear={() => {
              setSelectedPath("");
              if (!existing && name.trim() === autoFilledName) {
                setName("");
                setAutoFilledName("");
              }
            }}
          />
          {selectedPath ? (
            <div className="field-hint-note field-hint-path" title={selectedPath}>
              {selectedPath}
            </div>
          ) : (
            !isDefaultWs && (
              <div className="field-hint-note">{t("workspace:projectOptionalHint")}</div>
            )
          )}
        </div>
      </div>
    </Modal>
  );
};
