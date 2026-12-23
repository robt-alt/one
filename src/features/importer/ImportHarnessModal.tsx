import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import type {
  HarnessConversation,
  HarnessPreview,
  HarnessSourceMeta,
} from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { Modal } from "@/shared/ui/Modal";
import { PathPickerTrigger } from "@/shared/ui/PathPickerTrigger";
import { Select } from "@/shared/ui/Select";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";
import { formatTimestamp } from "@/shared/utils/formatters";
import { folderBaseName, normalizePath } from "@/shared/utils/media";

interface ImportHarnessModalProps {
  onClose: () => void;
}

export const ImportHarnessModal: React.FC<ImportHarnessModalProps> = ({ onClose }) => {
  const { t } = useTranslation(["importer", "workspace", "common"]);
  const agents = useAppStore((s) => s.agents);
  const workspaces = useAppStore((s) => s.workspaces);
  const defaultWorkspacePath = useAppStore(
    (s) => s.settings.default_workspace || s.defaultWorkspace
  );
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const setTab = useAppStore((s) => s.setTab);
  const toast = useAppStore((s) => s.toast);

  const defaultRoot = normalizePath(defaultWorkspacePath);
  const defaultWs = useMemo(
    () => workspaces.find((w) => w.is_default) || workspaces[0] || null,
    [workspaces]
  );

  const [items, setItems] = useState<HarnessConversation[]>([]);
  const [sources, setSources] = useState<HarnessSourceMeta[]>([]);
  const [loadingList, setLoadingList] = useState(true);
  const [sourceFilter, setSourceFilter] = useState("all");
  const [query, setQuery] = useState("");

  const [selected, setSelected] = useState<HarnessConversation | null>(null);
  const [preview, setPreview] = useState<HarnessPreview | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [previewExpanded, setPreviewExpanded] = useState(false);

  const [agentId, setAgentId] = useState("");
  const [selectedProjectPath, setSelectedProjectPath] = useState("");
  const [roomName, setRoomName] = useState("");
  const [importing, setImporting] = useState(false);

  const { picking, pick } = useFolderPicker();

  useEffect(() => {
    let active = true;
    (async () => {
      setLoadingList(true);
      try {
        const res = await ipc.listHarnessSessions("all", "", 100);
        if (!active) return;
        setItems(res.items);
        setSources(res.sources);
      } catch (e) {
        if (active) toast((e as Error).message);
      } finally {
        if (active) setLoadingList(false);
      }
    })();
    return () => {
      active = false;
    };
  }, [toast]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return items.filter((item) => {
      if (sourceFilter !== "all" && item.source !== sourceFilter) return false;
      if (!q) return true;
      return (
        item.title.toLowerCase().includes(q) ||
        item.project_name.toLowerCase().includes(q) ||
        item.label.toLowerCase().includes(q)
      );
    });
  }, [items, sourceFilter, query]);

  const selectConversation = async (item: HarnessConversation) => {
    setSelected(item);
    setPreview(null);
    setPreviewExpanded(false);
    setRoomName(item.title || "");

    // Auto-select matching provider agent (non-admin)
    const matchingAgent = agents.find(
      (a) => a.provider === item.provider && a.id !== defaultAdminId
    );
    setAgentId(matchingAgent?.id || "");

    // Carry over original conversation project directory (auto-created on import if missing)
    const normCwd = normalizePath(item.cwd);
    if (normCwd && normCwd !== defaultRoot) {
      setSelectedProjectPath(normCwd);
    } else {
      setSelectedProjectPath("");
    }

    setLoadingPreview(true);
    try {
      const prev = await ipc.previewHarnessSession(item.source, item.session_id, 14);
      setPreview(prev);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setLoadingPreview(false);
    }
  };

  const matchedWorkspace = useMemo(() => {
    if (!selectedProjectPath) return null;
    return workspaces.find((w) => normalizePath(w.cwd) === selectedProjectPath) || null;
  }, [selectedProjectPath, workspaces]);

  const willAutoCreateWorkspace = Boolean(selectedProjectPath) && !matchedWorkspace;

  const handlePickProject = async () => {
    try {
      const picked = await pick(selectedProjectPath || defaultRoot, t("workspace:pickProject"));
      if (picked) {
        const norm = normalizePath(picked);
        setSelectedProjectPath(norm === defaultRoot ? "" : norm);
      }
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleImport = async () => {
    if (!selected) return;
    setImporting(true);
    try {
      const room = await ipc.importHarnessSession({
        source: selected.source,
        session_id: selected.session_id,
        agent_id: agentId,
        room_name: roomName.trim(),
        workspace_id: matchedWorkspace
          ? matchedWorkspace.id
          : selectedProjectPath
            ? ""
            : defaultWs?.id || "ws_default",
        workspace_cwd: !matchedWorkspace && selectedProjectPath ? selectedProjectPath : "",
      });
      toast(t("importer:imported", { name: room.name }));
      onClose();
      setTab("messages");
      await selectRoom(room.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setImporting(false);
    }
  };

  const eligibleAgents = useMemo(() => {
    if (!selected) return [];
    return agents.filter((a) => a.provider === selected.provider && a.id !== defaultAdminId);
  }, [agents, selected, defaultAdminId]);

  return (
    <Modal
      title={t("importer:title")}
      subtitle={t("importer:subtitle")}
      size="wide"
      flushBody
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={!selected || importing}
            onClick={() => void handleImport()}
          >
            {importing ? t("importer:importing") : t("importer:submit")}
          </button>
        </>
      }
    >
      <div className="picker-shell" style={{ height: 480 }}>
        <div className="picker-left">
          <div className="picker-search-wrap">
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("importer:searchPlaceholder")}
            />
          </div>
          <div
            className="picker-tabs"
            onWheel={(e) => {
              if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
                e.currentTarget.scrollLeft += e.deltaY;
              }
            }}
          >
            <button
              type="button"
              className={`picker-tab ${sourceFilter === "all" ? "active" : ""}`}
              onClick={() => setSourceFilter("all")}
            >
              {t("importer:allSources")}
            </button>
            {sources.map((src) => (
              <button
                key={src.source}
                type="button"
                className={`picker-tab ${sourceFilter === src.source ? "active" : ""}`}
                onClick={() => setSourceFilter(src.source)}
              >
                {src.label}
              </button>
            ))}
          </div>
          <div className="picker-list">
            {loadingList ? (
              <div className="empty-inline" style={{ margin: 8 }}>
                {t("common:status.loading")}
              </div>
            ) : filtered.length === 0 ? (
              <div className="empty-inline" style={{ margin: 8 }}>
                {t("importer:emptyList")}
              </div>
            ) : (
              filtered.map((item) => {
                const isSel =
                  selected?.source === item.source && selected?.session_id === item.session_id;
                return (
                  <button
                    key={`${item.source}:${item.session_id}`}
                    type="button"
                    className={`picker-row ${isSel ? "selected" : ""}`}
                    style={{ alignItems: "flex-start" }}
                    onClick={() => void selectConversation(item)}
                  >
                    <div className="list-item-body">
                      <div className="list-item-top">
                        <span className="list-item-name">{item.title}</span>
                        <span className="list-item-time">{formatTimestamp(item.updated_at)}</span>
                      </div>
                      <div style={{ display: "flex", gap: 5, flexWrap: "wrap", marginTop: 5 }}>
                        <span className="badge">{item.label}</span>
                        <span className="badge">
                          {item.supports_native_fork ? t("importer:nativeFork") : t("importer:contextClone")}
                        </span>
                        {item.project_name && <span className="badge provider">{item.project_name}</span>}
                        {item.already_imported && (
                          <span className="badge ok">{t("importer:alreadyImported")}</span>
                        )}
                      </div>
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </div>

        <div className="picker-right" style={{ padding: 14, gap: 12 }}>
          {!selected ? (
            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center", color: "var(--text-muted)", fontSize: 13, textAlign: "center", padding: 24 }}>
              {t("importer:emptyPreview")}
            </div>
          ) : (
            <>
              <div style={{ fontWeight: 600, fontSize: 14 }}>{selected.title}</div>
              <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div className="field">
                  <label className="field-label-text">{t("importer:bindAgentLabel")}</label>
                  <Select
                    value={agentId}
                    onChange={setAgentId}
                    options={[
                      { value: "", label: t("importer:autoAgent") },
                      ...eligibleAgents.map((a) => ({
                        value: a.id,
                        label: a.name,
                        description:
                          [getAgentRoleLabel(a.title, t), a.personality].filter(Boolean).join(" · ") ||
                          undefined,
                      })),
                    ]}
                  />
                </div>

                <div className="field">
                  <label className="field-label-text">{t("importer:workspaceLabel")}</label>
                  <PathPickerTrigger
                    kind="folder"
                    label={
                      picking
                        ? t("workspace:pickingFolder")
                        : matchedWorkspace
                          ? matchedWorkspace.name
                          : selectedProjectPath
                            ? folderBaseName(selectedProjectPath) || selected.project_name
                            : defaultWs?.name || t("common:labels.defaultWorkspace")
                    }
                    hasValue={Boolean(selectedProjectPath)}
                    disabled={picking}
                    onPick={() => void handlePickProject()}
                    trailing={
                      willAutoCreateWorkspace && !picking ? (
                        <span className="badge provider">{t("importer:workspaceAutoCreate")}</span>
                      ) : undefined
                    }
                    canClear={Boolean(selectedProjectPath && !picking)}
                    clearTitle={t("workspace:clearProject")}
                    onClear={() => setSelectedProjectPath("")}
                  />
                </div>

                <div className="field">
                  <label className="field-label-text">{t("importer:roomNameLabel")}</label>
                  <input
                    type="text"
                    value={roomName}
                    placeholder={t("importer:roomNamePlaceholder")}
                    onChange={(e) => setRoomName(e.target.value)}
                  />
                </div>
              </div>

              <button
                type="button"
                className="importer-preview-toggle"
                disabled={loadingPreview}
                onClick={() => setPreviewExpanded((v) => !v)}
              >
                <span className="importer-preview-toggle-left">
                  <span className={`importer-preview-chevron ${previewExpanded ? "expanded" : ""}`}>
                    <ChevronRightIcon size={12} />
                  </span>
                  <span>{t("importer:previewSection")}</span>
                  <span className="importer-preview-count">
                    {loadingPreview
                      ? t("importer:loadingPreview")
                      : preview
                        ? t("importer:totalMessages", { count: preview.total_messages })
                        : ""}
                  </span>
                </span>
                {!loadingPreview && preview && preview.messages.length > 0 && (
                  <span className="importer-preview-action">
                    {previewExpanded
                      ? t("importer:collapsePreview")
                      : t("importer:expandPreview")}
                  </span>
                )}
              </button>

              {previewExpanded && preview && (
                <div className="importer-preview-list">
                  {preview.messages.map((m, idx) => (
                    <div
                      key={idx}
                      style={{
                        padding: "8px 10px",
                        borderRadius: 8,
                        background: m.role === "user" ? "var(--bg-active)" : "#fff",
                        border: "1px solid var(--border)",
                        fontSize: 12.5,
                        lineHeight: 1.5,
                        whiteSpace: "pre-wrap",
                        wordBreak: "break-word",
                      }}
                    >
                      <div
                        style={{
                          fontSize: 11,
                          fontWeight: 600,
                          color: "var(--text-muted)",
                          marginBottom: 3,
                        }}
                      >
                        {m.role === "user" ? t("importer:roleUser") : t("importer:roleAssistant")}
                      </div>
                      {m.content.slice(0, 320)}
                      {m.content.length > 320 ? "…" : ""}
                    </div>
                  ))}
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </Modal>
  );
};
