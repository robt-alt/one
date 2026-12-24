import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { ProjectDocCategory, Room, RoomDoc } from "@/shared/types/domain";
import { BookOpenIcon, FileTextIcon } from "@/shared/ui/Icons";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import { formatDocContributors, resolveSelfNickname } from "@/shared/utils/formatters";
import {
  buildDocPathMap,
  flattenDocParentOptions,
  isDocFolder,
  isDocPublished,
} from "@/shared/utils/projectDocTree";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

const CATEGORIES: ProjectDocCategory[] = ["design", "contract", "decision", "experience", "note"];

interface PromoteRoomDocModalProps {
  roomDoc: RoomDoc;
  room: Room;
  onClose: () => void;
}

/**
 * Explicit user-confirmation modal to promote a room-scoped document into a Project Space
 * (either creating a new published Project Space document or syncing an existing one).
 */
export const PromoteRoomDocModal: React.FC<PromoteRoomDocModalProps> = ({
  roomDoc,
  room,
  onClose,
}) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const upsertProjectDoc = useAppStore((s) => s.upsertProjectDoc);
  const upsertRoomDoc = useAppStore((s) => s.upsertRoomDoc);
  const toast = useAppStore((s) => s.toast);

  const rootWorkspaces = useMemo(
    () => workspaces.filter((w) => !w.parent_id),
    [workspaces]
  );

  const existingPromotedDoc = useMemo(
    () =>
      roomDoc.promoted_project_doc_id
        ? projectDocs.find(
            (d) =>
              d.id === roomDoc.promoted_project_doc_id &&
              !isDocFolder(d) &&
              isDocPublished(d)
          ) || null
        : null,
    [projectDocs, roomDoc.promoted_project_doc_id]
  );

  const defaultRootWsId = useMemo(() => {
    if (existingPromotedDoc?.root_workspace_id) {
      return existingPromotedDoc.root_workspace_id;
    }
    const roomRoot = resolveRootWorkspace(workspaces, room.workspace_id);
    return roomRoot?.id || rootWorkspaces[0]?.id || room.workspace_id || "";
  }, [existingPromotedDoc, workspaces, room.workspace_id, rootWorkspaces]);

  const [selectedRootWsId, setSelectedRootWsId] = useState<string>(defaultRootWsId);

  const targetRootNodes = useMemo(
    () => projectDocs.filter((d) => d.root_workspace_id === selectedRootWsId),
    [projectDocs, selectedRootWsId]
  );

  const existingReadableDocs = useMemo(
    () => targetRootNodes.filter((d) => !isDocFolder(d) && isDocPublished(d)),
    [targetRootNodes]
  );

  const pathMap = useMemo(() => buildDocPathMap(targetRootNodes), [targetRootNodes]);

  const parentSelectOptions = useMemo(() => {
    const treeOpts = flattenDocParentOptions(targetRootNodes, null);
    return [
      { value: "", label: t("projectSpace:parentRoot") },
      ...treeOpts.map((o) => ({ value: String(o.id), label: o.label })),
    ];
  }, [targetRootNodes, t]);

  const [mode, setMode] = useState<"create" | "update">(
    existingPromotedDoc ? "update" : "create"
  );
  const [targetDocId, setTargetDocId] = useState<string>(
    existingPromotedDoc
      ? String(existingPromotedDoc.id)
      : existingReadableDocs[0]
        ? String(existingReadableDocs[0].id)
        : ""
  );
  const [parentIdStr, setParentIdStr] = useState<string>("");
  const [title, setTitle] = useState(roomDoc.title);
  const [category, setCategory] = useState<ProjectDocCategory>(
    (roomDoc.category as ProjectDocCategory) || "design"
  );
  const [summary, setSummary] = useState(roomDoc.summary || "");
  const [saving, setSaving] = useState(false);

  const selfName = useMemo(
    () => resolveSelfNickname(rooms, room.id, t("common:labels.meShort")),
    [rooms, room.id, t]
  );

  const handleRootChange = (nextWsId: string) => {
    setSelectedRootWsId(nextWsId);
    setParentIdStr("");
    const nextDocs = projectDocs.filter(
      (d) => d.root_workspace_id === nextWsId && !isDocFolder(d) && isDocPublished(d)
    );
    if (nextDocs.length === 0) {
      setMode("create");
      setTargetDocId("");
    } else if (!nextDocs.some((d) => String(d.id) === targetDocId)) {
      setTargetDocId(String(nextDocs[0].id));
    }
  };

  const submit = async () => {
    const cleanTitle = title.trim();
    if (!cleanTitle) {
      toast(t("projectSpace:toast.titleRequired"));
      return;
    }
    if (!selectedRootWsId) {
      toast(t("chat:roomDocs.promote.noSpace"));
      return;
    }
    if (mode === "update" && !targetDocId) {
      toast(t("chat:roomDocs.promote.selectTargetDoc"));
      return;
    }

    setSaving(true);
    try {
      const pickedExisting =
        mode === "update"
          ? existingReadableDocs.find((d) => String(d.id) === targetDocId) || null
          : null;
      const mergedAuthor = formatDocContributors(
        [pickedExisting?.author_name, roomDoc.author_name].filter(Boolean).join("、"),
        selfName,
        t("common:labels.meShort")
      );
      const res = await ipc.promoteRoomDoc(room.id, roomDoc.id, {
        workspace_id: selectedRootWsId,
        parent_id: mode === "create" && parentIdStr ? Number(parentIdStr) : null,
        target_project_doc_id: mode === "update" && targetDocId ? Number(targetDocId) : null,
        title: cleanTitle,
        category,
        summary: summary.trim(),
        author_name: mergedAuthor,
      });
      upsertProjectDoc(res.project_doc);
      upsertRoomDoc(res.room_doc);
      const targetWsName =
        rootWorkspaces.find((w) => w.id === selectedRootWsId)?.name ||
        t("common:labels.defaultWorkspace");
      toast(
        mode === "update"
          ? t("chat:roomDocs.promote.syncedToast", {
              title: res.project_doc.title,
              version: res.project_doc.version,
            })
          : t("chat:roomDocs.promote.createdToast", {
              title: res.project_doc.title,
              space: targetWsName,
            })
      );
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const charCount = roomDoc.content.replace(/\s+/g, "").length;
  const isSyncMode = Boolean(existingPromotedDoc && mode === "update");

  return (
    <Modal
      title={
        isSyncMode
          ? t("chat:roomDocs.promote.syncModalTitle")
          : t("chat:roomDocs.promote.modalTitle")
      }
      size="default"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" disabled={saving} onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={saving}
            onClick={() => void submit()}
          >
            {saving
              ? t("projectSpace:inline.saving")
              : mode === "update"
                ? t("chat:roomDocs.promote.submitSync")
                : t("chat:roomDocs.promote.submitCreate")}
          </button>
        </>
      }
    >
      <div className="promote-rdoc-banner">
        <div className="promote-rdoc-banner-head">
          <FileTextIcon size={14} />
          <strong>{roomDoc.title}</strong>
          <span className="msg-room-doc-ver">v{roomDoc.version}</span>
          <span className="promote-rdoc-banner-meta">
            {t("chat:roomDocs.promote.sourceMeta", {
              count: charCount,
              author: roomDoc.author_name || t("common:labels.meShort"),
            })}
          </span>
        </div>
        <div className="promote-rdoc-banner-hint">
          <BookOpenIcon size={12.5} />
          <span>{t("chat:roomDocs.promote.publishHint")}</span>
        </div>
      </div>

      <div className="form-grid" style={{ marginTop: 14 }}>
        <div className="form-row">
          <label>{t("chat:roomDocs.promote.spaceLabel")}</label>
          <Select
            value={selectedRootWsId}
            onChange={handleRootChange}
            options={rootWorkspaces.map((w) => ({
              value: w.id,
              label: w.name,
            }))}
          />
        </div>

        {existingReadableDocs.length > 0 && (
          <div className="form-row">
            <label>{t("chat:roomDocs.promote.modeLabel")}</label>
            <div className="segmented-tabs">
              <button
                type="button"
                className={`segmented-tab ${mode === "create" ? "active" : ""}`}
                onClick={() => setMode("create")}
              >
                {t("chat:roomDocs.promote.modeCreate")}
              </button>
              <button
                type="button"
                className={`segmented-tab ${mode === "update" ? "active" : ""}`}
                onClick={() => {
                  setMode("update");
                  if (!targetDocId && existingReadableDocs[0]) {
                    setTargetDocId(String(existingReadableDocs[0].id));
                  }
                }}
              >
                {t("chat:roomDocs.promote.modeUpdate")}
              </button>
            </div>
          </div>
        )}

        {mode === "create" ? (
          <div className="form-row">
            <label>{t("projectSpace:parentLabel")}</label>
            <Select
              value={parentIdStr}
              onChange={setParentIdStr}
              options={parentSelectOptions}
            />
          </div>
        ) : (
          <div className="form-row">
            <label>{t("chat:roomDocs.promote.targetDocLabel")}</label>
            <Select
              value={targetDocId}
              onChange={setTargetDocId}
              options={existingReadableDocs.map((d) => ({
                value: String(d.id),
                label: `#${d.id} ${pathMap.get(d.id) || d.title} (v${d.version})`,
              }))}
            />
          </div>
        )}

        <div className="form-row">
          <label>{t("projectSpace:fields.titleLabel")}</label>
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder={t("projectSpace:fields.titlePlaceholder")}
          />
        </div>

        <div className="form-row">
          <label>{t("projectSpace:categoryLabel")}</label>
          <Select
            value={category}
            onChange={(v) => setCategory(v as ProjectDocCategory)}
            options={CATEGORIES.map((c) => ({
              value: c,
              label: t(`projectSpace:categories.${c}`),
            }))}
          />
        </div>

        <div className="form-row">
          <label>{t("projectSpace:fields.summaryLabel")}</label>
          <input
            type="text"
            value={summary}
            onChange={(e) => setSummary(e.target.value)}
            placeholder={t("projectSpace:fields.summaryPlaceholder")}
          />
        </div>
      </div>
    </Modal>
  );
};
