import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { DocPresenceBanner } from "@/features/projectSpace/DocPresenceBar";
import { useDocPresenceMap } from "@/features/projectSpace/docPresence";
import { ipc } from "@/shared/api/ipcClient";
import type {
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocNodeType,
} from "@/shared/types/domain";
import { BookOpenIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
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

export interface ProjectDocPrefill {
  title?: string;
  category?: ProjectDocCategory;
  summary?: string;
  content?: string;
  source_room_id?: string;
  source_room_name?: string;
  source_msg_id?: number;
  author_name?: string;
}

interface ProjectDocModalProps {
  existing: ProjectDoc | null;
  workspaceId: string;
  initialParentId?: number | null;
  initialNodeType?: ProjectDocNodeType;
  prefill?: ProjectDocPrefill;
  onClose: () => void;
}

export const ProjectDocModal: React.FC<ProjectDocModalProps> = ({
  existing,
  workspaceId,
  initialParentId,
  initialNodeType,
  prefill,
  onClose,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const selectProjectSpaceDoc = useAppStore((s) => s.selectProjectSpaceDoc);
  const selfName = useMemo(
    () =>
      resolveSelfNickname(
        rooms,
        prefill?.source_room_id || activeRoomId,
        t("common:labels.meShort")
      ),
    [rooms, prefill?.source_room_id, activeRoomId, t]
  );
  const toast = useAppStore((s) => s.toast);

  const rootWs = useMemo(
    () => resolveRootWorkspace(workspaces, existing?.root_workspace_id || workspaceId),
    [workspaces, existing, workspaceId]
  );
  const rootName = rootWs?.name || t("common:labels.defaultWorkspace");

  const rootNodes = useMemo(
    () => (rootWs ? projectDocs.filter((d) => d.root_workspace_id === rootWs.id) : []),
    [projectDocs, rootWs]
  );
  const presenceMap = useDocPresenceMap(rootWs?.id || "", rootNodes);
  const editingPresence = existing ? presenceMap.get(existing.id) || null : null;

  const existingReadableDocs = useMemo(
    () => rootNodes.filter((d) => !isDocFolder(d) && isDocPublished(d)),
    [rootNodes]
  );

  const pathMap = useMemo(() => buildDocPathMap(rootNodes), [rootNodes]);

  const parentSelectOptions = useMemo(() => {
    const treeOpts = flattenDocParentOptions(rootNodes, existing?.id ?? null);
    return [
      { value: "", label: t("projectSpace:parentRoot") },
      ...treeOpts.map((o) => ({ value: String(o.id), label: o.label })),
    ];
  }, [rootNodes, existing, t]);

  const isFromMessage = !existing && Boolean(prefill?.source_msg_id || prefill?.content);
  const canUpdateExisting = isFromMessage && existingReadableDocs.length > 0;
  const canSwitchNodeType = !existing && !isFromMessage;

  const [nodeType, setNodeType] = useState<ProjectDocNodeType>(() => {
    if (existing) return isDocFolder(existing) ? "folder" : "doc";
    if (isFromMessage) return "doc";
    return initialNodeType || "doc";
  });
  const isFolder = nodeType === "folder";

  const [mode, setMode] = useState<"create" | "update">("create");
  const [targetDocId, setTargetDocId] = useState<string>(
    existingReadableDocs[0] ? String(existingReadableDocs[0].id) : ""
  );
  const [parentIdStr, setParentIdStr] = useState<string>(() => {
    const pid = existing ? existing.parent_id : initialParentId ?? null;
    return pid !== null && pid > 0 ? String(pid) : "";
  });
  const [title, setTitle] = useState(existing?.title || prefill?.title || "");
  const [category, setCategory] = useState<ProjectDocCategory>(
    ((existing?.category || prefill?.category || "design") as ProjectDocCategory)
  );
  const [summary, setSummary] = useState(existing?.summary || prefill?.summary || "");
  const [content, setContent] = useState(existing?.content || prefill?.content || "");
  const [editorTab, setEditorTab] = useState<"edit" | "preview">("edit");
  const [saving, setSaving] = useState(false);

  const handleModeSwitch = (nextMode: "create" | "update") => {
    setMode(nextMode);
    if (nextMode === "update" && existingReadableDocs.length > 0) {
      const picked =
        existingReadableDocs.find((d) => String(d.id) === targetDocId) ||
        existingReadableDocs[0];
      setTargetDocId(String(picked.id));
      setTitle(picked.title);
      setCategory((picked.category as ProjectDocCategory) || "design");
      setParentIdStr(picked.parent_id ? String(picked.parent_id) : "");
      if (!summary.trim()) {
        setSummary(picked.summary);
      }
    }
  };

  const handleSelectTargetDoc = (nextId: string) => {
    setTargetDocId(nextId);
    const picked = existingReadableDocs.find((d) => String(d.id) === nextId);
    if (picked) {
      setTitle(picked.title);
      setCategory((picked.category as ProjectDocCategory) || "design");
      setParentIdStr(picked.parent_id ? String(picked.parent_id) : "");
    }
  };

  const submit = async () => {
    const cleanTitle = title.trim();
    const cleanContent = content.trim();
    const parsedParentId = parentIdStr ? Number(parentIdStr) : null;

    if (!cleanTitle) {
      toast(t("projectSpace:toast.titleRequired"));
      return;
    }
    if (!isFolder && !cleanContent) {
      toast(t("projectSpace:toast.contentRequired"));
      return;
    }

    setSaving(true);
    try {
      if (existing) {
        const updated = await ipc.updateProjectDoc(existing.id, {
          parent_id: parsedParentId,
          title: cleanTitle,
          category: isFolder ? undefined : category,
          summary: summary.trim(),
          content: isFolder ? undefined : cleanContent,
        });
        selectProjectSpaceDoc(updated.id);
        toast(
          isFolder
            ? t("projectSpace:toast.folderUpdated", { title: updated.title })
            : t("projectSpace:toast.updated", {
                title: updated.title,
                version: updated.version,
              })
        );
      } else if (mode === "update" && targetDocId) {
        const pickedDoc = existingReadableDocs.find((d) => String(d.id) === targetDocId);
        const mergedAuthors = formatDocContributors(
          [pickedDoc?.author_name, prefill?.author_name].filter(Boolean).join("、"),
          selfName,
          t("common:labels.meShort")
        );
        const updated = await ipc.updateProjectDoc(Number(targetDocId), {
          parent_id: parsedParentId,
          title: cleanTitle,
          category,
          summary: summary.trim(),
          content: cleanContent,
          source_room_id: prefill?.source_room_id,
          source_room_name: prefill?.source_room_name,
          source_msg_id: prefill?.source_msg_id,
          author_name: mergedAuthors,
        });
        selectProjectSpaceDoc(updated.id);
        toast(
          t("projectSpace:toast.updated", {
            title: updated.title,
            version: updated.version,
          })
        );
      } else {
        const authors = formatDocContributors(
          prefill?.author_name,
          selfName,
          t("common:labels.meShort")
        );
        const created = await ipc.createProjectDoc({
          workspace_id: workspaceId || rootWs?.id || "",
          parent_id: parsedParentId,
          node_type: nodeType,
          title: cleanTitle,
          category: isFolder ? "design" : category,
          summary: summary.trim(),
          content: isFolder ? "" : cleanContent,
          source_room_id: prefill?.source_room_id || "",
          source_room_name: prefill?.source_room_name || "",
          source_msg_id: prefill?.source_msg_id ?? null,
          author_name: authors,
        });
        selectProjectSpaceDoc(created.id);
        toast(
          isFolder
            ? t("projectSpace:toast.folderCreated", { title: created.title })
            : t("projectSpace:toast.created", { root: rootName })
        );
      }
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const modalTitle = existing
    ? isFolder
      ? t("projectSpace:editFolder")
      : t("projectSpace:editDoc")
    : isFromMessage
      ? t("projectSpace:saveFromMsgTitle")
      : isFolder
        ? t("projectSpace:newFolder")
        : t("projectSpace:newDoc");

  const submitLabel = existing
    ? isFolder
      ? t("projectSpace:submitUpdateFolder")
      : t("projectSpace:submitUpdate")
    : mode === "update"
      ? t("projectSpace:submitUpdate")
      : isFolder
        ? t("projectSpace:submitCreateFolder")
        : t("projectSpace:submitCreate");

  return (
    <Modal
      title={modalTitle}
      size={isFolder ? "compact" : "wide"}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={saving}
            onClick={() => void submit()}
          >
            {submitLabel}
          </button>
        </>
      }
    >
      <div className="pdoc-modal-form">
        <div className="pdoc-modal-top-bar">
          <div className="pdoc-root-pill">
            <BookOpenIcon size={14} />
            <span>{t("projectSpace:targetRootLabel")}：</span>
            <strong>{rootName}</strong>
          </div>

          {canSwitchNodeType && (
            <div className="pdoc-mode-switch">
              <button
                type="button"
                className={`pdoc-mode-btn ${nodeType === "doc" ? "active" : ""}`}
                onClick={() => setNodeType("doc")}
              >
                {t("projectSpace:nodeTypes.doc")}
              </button>
              <button
                type="button"
                className={`pdoc-mode-btn ${nodeType === "folder" ? "active" : ""}`}
                onClick={() => setNodeType("folder")}
              >
                {t("projectSpace:nodeTypes.folder")}
              </button>
            </div>
          )}

          {canUpdateExisting && (
            <div className="pdoc-mode-switch">
              <button
                type="button"
                className={`pdoc-mode-btn ${mode === "create" ? "active" : ""}`}
                onClick={() => handleModeSwitch("create")}
              >
                {t("projectSpace:modeCreate")}
              </button>
              <button
                type="button"
                className={`pdoc-mode-btn ${mode === "update" ? "active" : ""}`}
                onClick={() => handleModeSwitch("update")}
              >
                {t("projectSpace:modeUpdate")}
              </button>
            </div>
          )}
        </div>

        {existing && !isFolder && editingPresence && (
          <DocPresenceBanner
            summary={editingPresence}
            currentVersion={existing.version}
            mode="editWarning"
          />
        )}

        {canUpdateExisting && mode === "update" && (
          <div className="field">
            <label className="field-label-text">{t("projectSpace:selectExistingLabel")}</label>
            <Select
              value={targetDocId}
              onChange={handleSelectTargetDoc}
              options={existingReadableDocs.map((d) => ({
                value: String(d.id),
                label: `${pathMap.get(d.id) || d.title} (#${d.id} · v${d.version})`,
              }))}
            />
          </div>
        )}

        <div className="pdoc-modal-row">
          <div className="field" style={{ flex: 1 }}>
            <label className="field-label-text" htmlFor="pdoc-title-input">
              {isFolder
                ? t("projectSpace:fields.folderTitleLabel")
                : t("projectSpace:fields.titleLabel")}
            </label>
            <input
              id="pdoc-title-input"
              type="text"
              value={title}
              autoFocus
              placeholder={
                isFolder
                  ? t("projectSpace:fields.folderTitlePlaceholder")
                  : t("projectSpace:fields.titlePlaceholder")
              }
              onChange={(e) => setTitle(e.target.value)}
            />
          </div>

          {!isFolder && (
            <div className="field" style={{ width: 150 }}>
              <label className="field-label-text">{t("projectSpace:categoryLabel")}</label>
              <Select
                value={category}
                onChange={(val) => setCategory(val as ProjectDocCategory)}
                options={CATEGORIES.map((c) => ({
                  value: c,
                  label: t(`projectSpace:categories.${c}`),
                }))}
              />
            </div>
          )}
        </div>

        <div className="field">
          <label className="field-label-text">{t("projectSpace:parentLabel")}</label>
          <Select
            value={parentIdStr}
            onChange={setParentIdStr}
            options={parentSelectOptions}
          />
        </div>

        <div className="field">
          <label className="field-label-text" htmlFor="pdoc-summary-input">
            {isFolder
              ? t("projectSpace:fields.folderDescLabel")
              : t("projectSpace:fields.summaryLabel")}
          </label>
          <input
            id="pdoc-summary-input"
            type="text"
            value={summary}
            placeholder={
              isFolder
                ? t("projectSpace:fields.folderDescPlaceholder")
                : t("projectSpace:fields.summaryPlaceholder")
            }
            onChange={(e) => setSummary(e.target.value)}
          />
        </div>

        {!isFolder && (
          <div className="field">
            <div className="pdoc-editor-head">
              <label className="field-label-text" htmlFor="pdoc-content-input">
                {t("projectSpace:fields.contentLabel")}
              </label>
              <div className="pdoc-mode-switch">
                <button
                  type="button"
                  className={`pdoc-mode-btn ${editorTab === "edit" ? "active" : ""}`}
                  onClick={() => setEditorTab("edit")}
                >
                  {t("projectSpace:fields.tabEdit")}
                </button>
                <button
                  type="button"
                  className={`pdoc-mode-btn ${editorTab === "preview" ? "active" : ""}`}
                  onClick={() => setEditorTab("preview")}
                >
                  {t("projectSpace:fields.tabPreview")}
                </button>
              </div>
            </div>

            {editorTab === "edit" ? (
              <textarea
                id="pdoc-content-input"
                className="pdoc-textarea"
                rows={12}
                value={content}
                placeholder={t("projectSpace:fields.contentPlaceholder")}
                onChange={(e) => setContent(e.target.value)}
              />
            ) : (
              <div className="pdoc-preview-box">
                <MarkdownView content={content || ""} />
              </div>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
};
