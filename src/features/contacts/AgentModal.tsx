import { useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { FEATURE_FLAGS } from "@/shared/config/features";
import type { Agent } from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { AvatarPicker } from "@/shared/ui/AvatarPicker";
import { Modal } from "@/shared/ui/Modal";
import { ModelEffortSelect } from "@/shared/ui/ModelEffortSelect";
import { Select } from "@/shared/ui/Select";
import {
  getAgentRoleDefaultPrompt,
  getAgentRoleOptions,
  isBuiltInRolePrompt,
  normalizeAgentRoleKey,
} from "@/shared/utils/agentRoles";
import { isAvatarImageUrl, readFileAsBase64 } from "@/shared/utils/media";

interface AgentModalProps {
  existing: Agent;
  onClose: () => void;
}

export const AgentModal: React.FC<AgentModalProps> = ({ existing, onClose }) => {
  const { t } = useTranslation(["contacts", "common"]);
  const providers = useAppStore((s) => s.providers);
  const remoteNodes = useAppStore((s) => s.remoteNodes);
  const skills = useAppStore((s) => s.skills);
  const defaultAgentTaskLimit = useAppStore((s) => s.settings.default_agent_task_limit ?? 3);
  const toast = useAppStore((s) => s.toast);

  const remoteEdgeNodes = useMemo(
    () => remoteNodes.filter((n) => !n.is_local),
    [remoteNodes]
  );

  const [nodeId, setNodeId] = useState(() =>
    existing.node_id && existing.node_id !== "local" ? existing.node_id : ""
  );

  const selectedRemoteNode = useMemo(
    () => (nodeId ? remoteEdgeNodes.find((n) => n.node_id === nodeId) || null : null),
    [nodeId, remoteEdgeNodes]
  );

  const selectableProviders = useMemo(() => {
    if (selectedRemoteNode && selectedRemoteNode.providers.length > 0) {
      const list = selectedRemoteNode.providers.map((pid) => {
        const known = providers.find((p) => p.id === pid);
        return known
          ? { ...known, available: true }
          : {
              id: pid,
              label: pid,
              available: true,
              description: "",
            };
      });
      if (existing?.provider && !list.some((p) => p.id === existing.provider)) {
        const current = providers.find((p) => p.id === existing.provider);
        list.unshift(
          current
            ? current
            : { id: existing.provider, label: existing.provider, available: false, description: "" }
        );
      }
      return list;
    }
    const ready = providers.filter((p) => p.available);
    if (existing?.provider && !ready.some((p) => p.id === existing.provider)) {
      const current = providers.find((p) => p.id === existing.provider);
      if (current) return [current, ...ready];
    }
    return ready;
  }, [providers, existing?.provider, selectedRemoteNode]);

  const hostNodeOptions = useMemo(() => {
    const opts = [
      {
        value: "",
        label: t("contacts:modal.hostNodeLocal"),
        description: t("contacts:modal.hostNodeLocalDesc"),
      },
      ...remoteEdgeNodes.map((n) => ({
        value: n.node_id,
        label: `${n.node_name} (${
          n.online ? t("contacts:modal.hostNodeOnline") : t("contacts:modal.hostNodeOffline")
        })`,
        description:
          [
            n.os && n.arch ? `${n.os}/${n.arch}` : n.os || "",
            n.providers.length > 0 ? n.providers.join(", ") : "",
          ]
            .filter(Boolean)
            .join(" · ") || undefined,
      })),
    ];
    if (nodeId && !remoteEdgeNodes.some((n) => n.node_id === nodeId)) {
      opts.push({
        value: nodeId,
        label: `${nodeId} (${t("contacts:modal.hostNodeOffline")})`,
        description: undefined,
      });
    }
    return opts;
  }, [remoteEdgeNodes, nodeId, t]);

  const [name, setName] = useState(existing.name || "");
  const [title, setTitle] = useState(() => normalizeAgentRoleKey(existing.title));
  const [personality, setPersonality] = useState(existing.personality || "");
  const [provider, setProvider] = useState(
    () => existing.provider || providers.find((p) => p.available)?.id || ""
  );
  const [sandboxMode, setSandboxMode] = useState(existing.sandbox_mode || "safe");
  const [model, setModel] = useState(existing.model || "");
  const [effort, setEffort] = useState(existing.reasoning_effort || "");
  const [emoji, setEmoji] = useState(existing.avatar_emoji || "🤖");
  const [color, setColor] = useState(existing.avatar_color || "#1456f0");
  const [rolePrompt, setRolePrompt] = useState(() => existing.role_prompt || "");
  const [enabledSkills, setEnabledSkills] = useState<string[]>(existing.enabled_skills || []);
  const [maxParallelTasks, setMaxParallelTasks] = useState(() =>
    existing.max_parallel_tasks && existing.max_parallel_tasks > 0
      ? String(existing.max_parallel_tasks)
      : ""
  );
  const [showAvatarPanel, setShowAvatarPanel] = useState(false);
  const [uploadingAvatar, setUploadingAvatar] = useState(false);
  const [saving, setSaving] = useState(false);
  const avatarFileInputRef = useRef<HTMLInputElement>(null);

  const handleUploadAvatar = async (file: File) => {
    if (file.size > 5 * 1024 * 1024) {
      toast(t("contacts:team.avatarFileTooLarge"));
      return;
    }
    setUploadingAvatar(true);
    try {
      const b64 = await readFileAsBase64(file);
      const att = await ipc.uploadFileBytes(file.name, b64, file.type);
      setEmoji(att.url);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setUploadingAvatar(false);
    }
  };

  const currentRoleDefaultPrompt = getAgentRoleDefaultPrompt(title, t);
  const isUsingDefaultPrompt =
    Boolean(currentRoleDefaultPrompt) && rolePrompt.trim() === currentRoleDefaultPrompt;

  const handleTitleChange = (rawRole: string) => {
    const nextRole = normalizeAgentRoleKey(rawRole);
    setTitle(nextRole);
    const nextDefault = getAgentRoleDefaultPrompt(nextRole, t);
    if (nextDefault && (!rolePrompt.trim() || isBuiltInRolePrompt(rolePrompt, t))) {
      setRolePrompt(nextDefault);
    }
  };

  const handleNodeChange = (nextNodeId: string) => {
    setNodeId(nextNodeId);
    if (nextNodeId) {
      const target = remoteEdgeNodes.find((n) => n.node_id === nextNodeId);
      if (target && target.providers.length > 0 && !target.providers.includes(provider)) {
        setProvider(target.providers[0]);
        setModel("");
        setEffort("");
      }
    } else {
      const localReady = providers.filter((p) => p.available);
      if (localReady.length > 0 && !localReady.some((p) => p.id === provider)) {
        setProvider(localReady[0].id);
        setModel("");
        setEffort("");
      }
    }
  };

  const presets = t("contacts:modal.personalityPresets", { returnObjects: true }) as string[];

  const toggleSkill = (id: string) => {
    setEnabledSkills((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const submit = async () => {
    const cleanName = name.trim();
    if (!cleanName) {
      toast(t("contacts:modal.nameRequired"));
      return;
    }
    if (!provider) {
      toast(t("contacts:modal.noAvailableProvider"));
      return;
    }
    const rawLimit = maxParallelTasks.trim();
    let parsedParallelLimit: number | null = null;
    if (rawLimit !== "") {
      const n = Number(rawLimit);
      if (!Number.isInteger(n) || n < 1 || n > 32) {
        toast(t("contacts:modal.maxParallelInvalid"));
        return;
      }
      parsedParallelLimit = n;
    }
    setSaving(true);
    try {
      const payload = {
        name: cleanName,
        title: title.trim(),
        personality: personality.trim(),
        provider,
        sandbox_mode: sandboxMode,
        model,
        reasoning_effort: effort,
        avatar_emoji: emoji,
        avatar_color: color,
        role_prompt: rolePrompt.trim(),
        enabled_skills: enabledSkills,
        node_id: nodeId,
        max_parallel_tasks: parsedParallelLimit,
      };
      await ipc.updateAgent(existing.id, payload);
      toast(t("contacts:modal.updated", { name: cleanName }));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={t("contacts:modal.editTitle")}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-tour="agent-submit-btn"
            disabled={saving || !provider}
            onClick={() => void submit()}
          >
            {t("contacts:modal.submitSave")}
          </button>
        </>
      }
    >
      <div style={{ display: "flex", alignItems: "center", gap: 14 }}>
        <div style={{ cursor: "pointer" }} onClick={() => setShowAvatarPanel((v) => !v)}>
          <AgentAvatar emoji={emoji} color={color} size="lg" />
        </div>
        <div style={{ flex: 1, display: "flex", flexDirection: "column", gap: 6 }}>
          <div className="field-row">
            <div className="field" data-tour="agent-field-name">
              <label className="field-label-text">{t("contacts:modal.nameLabel")}</label>
              <input
                type="text"
                value={name}
                placeholder={t("contacts:modal.namePlaceholder")}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="field" data-tour="agent-field-role">
              <label className="field-label-text">{t("contacts:modal.titleLabel")}</label>
              <Select
                value={title}
                onChange={handleTitleChange}
                placeholder={t("contacts:modal.titlePlaceholder")}
                options={getAgentRoleOptions(t)}
              />
            </div>
          </div>
          <button
            type="button"
            className="ws-add-btn"
            style={{ alignSelf: "flex-start", paddingLeft: 0 }}
            onClick={() => setShowAvatarPanel((v) => !v)}
          >
            {showAvatarPanel ? t("contacts:modal.avatarCollapse") : t("contacts:modal.avatarCustomize")}
          </button>
        </div>
      </div>

      {showAvatarPanel && (
        <div
          style={{
            padding: 12,
            background: "var(--bg-side)",
            borderRadius: 10,
            display: "flex",
            flexDirection: "column",
            gap: 10,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-sub)" }}>
              {t("contacts:team.avatarPickerIconLabel")}
            </span>
            <div style={{ display: "inline-flex", gap: 8 }}>
              <input
                ref={avatarFileInputRef}
                type="file"
                accept="image/*"
                style={{ display: "none" }}
                onChange={(e) => {
                  const file = e.target.files?.[0];
                  if (file) void handleUploadAvatar(file);
                  e.target.value = "";
                }}
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={uploadingAvatar}
                onClick={() => avatarFileInputRef.current?.click()}
              >
                {uploadingAvatar
                  ? t("contacts:team.uploadingAvatarBtn")
                  : t("contacts:team.uploadAvatarBtn")}
              </button>
              {isAvatarImageUrl(emoji) && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => setEmoji(name.trim().slice(0, 1) || "🤖")}
                >
                  {t("contacts:team.clearAvatarImageBtn")}
                </button>
              )}
            </div>
          </div>
          <AvatarPicker
            emoji={isAvatarImageUrl(emoji) ? "" : emoji}
            color={color}
            onEmojiChange={setEmoji}
            onColorChange={setColor}
          />
        </div>
      )}

      <div className="field" data-tour="agent-field-personality">
        <label className="field-label-text">{t("contacts:modal.personalityLabel")}</label>
        <input
          type="text"
          value={personality}
          placeholder={t("contacts:modal.personalityPlaceholder")}
          onChange={(e) => setPersonality(e.target.value)}
        />
        <div className="preset-chips">
          {presets.map((p) => (
            <button
              key={p}
              type="button"
              className={`preset-chip ${personality === p ? "active" : ""}`}
              onClick={() => setPersonality(p)}
            >
              {p}
            </button>
          ))}
        </div>
      </div>

      <div className="field" data-tour="agent-field-node">
        <label className="field-label-text">{t("contacts:modal.hostNodeLabel")}</label>
        <Select value={nodeId} onChange={handleNodeChange} options={hostNodeOptions} />
        {selectedRemoteNode && (
          <div className="remote-field-hint">
            {t("contacts:modal.hostNodeRemoteHint", { node: selectedRemoteNode.node_name })}
          </div>
        )}
      </div>

      <div className="field-row">
        <div className="field" data-tour="agent-field-provider">
          <label className="field-label-text">{t("contacts:modal.providerLabel")}</label>
          <Select
            value={provider}
            disabled={selectableProviders.length === 0}
            placeholder={t("contacts:modal.noAvailableProvider")}
            onChange={(next) => {
              setProvider(next);
              setModel("");
              setEffort("");
            }}
            options={selectableProviders.map((p) => ({
              value: p.id,
              label: p.label,
              description: !p.available
                ? t("contacts:modal.providerCurrentUnavailable")
                : p.description || undefined,
            }))}
          />
        </div>
        <div className="field" data-tour="agent-field-sandbox">
          <label className="field-label-text">{t("contacts:modal.sandboxLabel")}</label>
          <Select
            value={sandboxMode}
            onChange={setSandboxMode}
            options={[
              { value: "readonly", label: t("common:sandbox.readonly") },
              { value: "safe", label: t("common:sandbox.safe") },
              { value: "auto", label: t("common:sandbox.auto") },
            ]}
          />
        </div>
      </div>

      <div data-tour="agent-field-model">
        <ModelEffortSelect
          provider={provider}
          model={model}
          effort={effort}
          onModelChange={setModel}
          onEffortChange={setEffort}
        />
      </div>

      <div className="field" data-tour="agent-field-parallel-limit">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <label className="field-label-text">{t("contacts:modal.maxParallelLabel")}</label>
          {maxParallelTasks.trim() !== "" && (
            <button
              type="button"
              className="ws-add-btn"
              style={{ padding: 0, fontSize: 12 }}
              onClick={() => setMaxParallelTasks("")}
            >
              {t("contacts:modal.maxParallelReset")}
            </button>
          )}
        </div>
        <input
          type="number"
          min={1}
          max={32}
          value={maxParallelTasks}
          placeholder={t("contacts:modal.maxParallelPlaceholder", {
            count: defaultAgentTaskLimit,
          })}
          onChange={(e) => setMaxParallelTasks(e.target.value)}
        />
        <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
          {t("contacts:modal.maxParallelHint", { count: defaultAgentTaskLimit })}
        </span>
      </div>

      <div className="field" data-tour="agent-field-prompt">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <label className="field-label-text">{t("contacts:modal.promptLabel")}</label>
          {currentRoleDefaultPrompt &&
            (isUsingDefaultPrompt ? (
              <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                {t("contacts:modal.promptDefaultHint")}
              </span>
            ) : (
              <button
                type="button"
                className="ws-add-btn"
                style={{ padding: 0, fontSize: 12 }}
                onClick={() => setRolePrompt(currentRoleDefaultPrompt)}
              >
                {t("contacts:modal.promptUseDefault")}
              </button>
            ))}
        </div>
        <textarea
          rows={5}
          value={rolePrompt}
          placeholder={t("contacts:modal.promptPlaceholder")}
          onChange={(e) => setRolePrompt(e.target.value)}
        />
      </div>

      {FEATURE_FLAGS.VAULT_ENABLED && skills.length > 0 && (
        <div className="field">
          <label className="field-label-text">
            {t("contacts:modal.skillsLabel")}
            <span style={{ fontWeight: 400, marginLeft: 8, color: "var(--text-muted)", fontSize: 11.5 }}>
              {t("contacts:modal.skillsHint")}
            </span>
          </label>
          <div className="preset-chips">
            {skills.map((sk) => {
              const active = enabledSkills.includes(sk.id);
              return (
                <button
                  key={sk.id}
                  type="button"
                  className={`preset-chip ${active ? "active" : ""}`}
                  onClick={() => toggleSkill(sk.id)}
                >
                  {active ? "✓ " : ""}
                  {sk.name}
                </button>
              );
            })}
          </div>
        </div>
      )}
    </Modal>
  );
};
