import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { Memory, MemoryScope, Skill } from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";

interface MemoryModalProps {
  existing: Memory | null;
  prefill?: {
    title?: string;
    content?: string;
    scope?: MemoryScope;
    agent_id?: string | null;
    root_workspace_id?: string;
    source_room_id?: string;
    source_msg_id?: number;
  };
  onClose: () => void;
}

export const MemoryModal: React.FC<MemoryModalProps> = ({ existing, prefill, onClose }) => {
  const { t } = useTranslation(["vault", "common"]);
  const agents = useAppStore((s) => s.agents);
  const workspaces = useAppStore((s) => s.workspaces);
  const toast = useAppStore((s) => s.toast);

  const rootProjects = useMemo(
    () => workspaces.filter((w) => !w.parent_id),
    [workspaces]
  );

  const [title, setTitle] = useState(existing?.title || prefill?.title || "");
  const [content, setContent] = useState(existing?.content || prefill?.content || "");
  const [scope, setScope] = useState<MemoryScope>(
    existing?.scope || prefill?.scope || (rootProjects.length > 0 ? "project" : "global")
  );
  const [rootWorkspaceId, setRootWorkspaceId] = useState(
    existing?.root_workspace_id || prefill?.root_workspace_id || rootProjects[0]?.id || ""
  );
  const [agentId, setAgentId] = useState(
    existing?.agent_id || prefill?.agent_id || agents[0]?.id || ""
  );
  const [saving, setSaving] = useState(false);

  const titleIme = useImeInput();

  const submit = async () => {
    setSaving(true);
    try {
      const effectiveScope: MemoryScope =
        scope === "project" && !rootWorkspaceId ? "global" : scope;
      const payload = {
        title: title.trim(),
        content: content.trim(),
        scope: effectiveScope,
        root_workspace_id: effectiveScope === "project" ? rootWorkspaceId : existing?.root_workspace_id || "",
        agent_id: effectiveScope === "agent" ? agentId || null : null,
        source_room_id: prefill?.source_room_id || null,
        source_msg_id: prefill?.source_msg_id || null,
      };
      if (existing) await ipc.updateMemory(existing.id, payload);
      else await ipc.createMemory(payload);
      toast(t("vault:memories.saved"));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={existing ? t("vault:memories.modalEdit") : t("vault:memories.modalCreate")}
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
            {t("common:actions.save")}
          </button>
        </>
      }
    >
      <div className="field">
        <label className="field-label-text">{t("vault:memories.titleLabel")}</label>
        <input
          type="text"
          value={title}
          placeholder={t("vault:memories.titlePlaceholder")}
          onChange={(e) => setTitle(e.target.value)}
          onCompositionStart={titleIme.onCompositionStart}
          onCompositionEnd={titleIme.onCompositionEnd}
        />
      </div>
      <div className="field-row">
        <div className="field">
          <label className="field-label-text">{t("vault:memories.scopeLabel")}</label>
          <Select
            value={scope}
            onChange={(v) => setScope(v as MemoryScope)}
            options={[
              ...(rootProjects.length > 0
                ? [{ value: "project", label: t("vault:memories.scopeProject") }]
                : []),
              { value: "global", label: t("vault:memories.scopeGlobal") },
              { value: "agent", label: t("vault:memories.scopeAgent") },
            ]}
          />
        </div>
        {scope === "project" && rootProjects.length > 0 && (
          <div className="field">
            <label className="field-label-text">{t("vault:memories.projectOwnerLabel")}</label>
            <Select
              value={rootWorkspaceId}
              onChange={setRootWorkspaceId}
              options={rootProjects.map((ws) => ({
                value: ws.id,
                label: ws.name,
              }))}
            />
          </div>
        )}
        {scope === "agent" && (
          <div className="field">
            <label className="field-label-text">{t("vault:memories.ownerLabel")}</label>
            <Select
              value={agentId}
              onChange={setAgentId}
              options={agents.map((a) => ({
                value: a.id,
                label: a.name,
              }))}
            />
          </div>
        )}
      </div>
      <div className="field">
        <label className="field-label-text">{t("vault:memories.contentLabel")}</label>
        <textarea
          rows={5}
          value={content}
          placeholder={t("vault:memories.contentPlaceholder")}
          onChange={(e) => setContent(e.target.value)}
        />
      </div>
    </Modal>
  );
};

interface SkillModalProps {
  existing: Skill | null;
  onClose: () => void;
}

export const SkillModal: React.FC<SkillModalProps> = ({ existing, onClose }) => {
  const { t } = useTranslation(["vault", "common"]);
  const toast = useAppStore((s) => s.toast);

  const [name, setName] = useState(existing?.name || "");
  const [description, setDescription] = useState(existing?.description || "");
  const [instructions, setInstructions] = useState(existing?.instructions || "");
  const [saving, setSaving] = useState(false);

  const nameIme = useImeInput();
  const descIme = useImeInput();

  const submit = async () => {
    setSaving(true);
    try {
      const payload = {
        name: name.trim(),
        description: description.trim(),
        instructions: instructions.trim(),
      };
      if (existing) await ipc.updateSkill(existing.id, payload);
      else await ipc.createSkill(payload);
      toast(t("vault:skills.saved"));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={existing ? t("vault:skills.modalEdit") : t("vault:skills.modalCreate")}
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
            {t("common:actions.save")}
          </button>
        </>
      }
    >
      <div className="field">
        <label className="field-label-text">{t("vault:skills.nameLabel")}</label>
        <input
          type="text"
          value={name}
          placeholder={t("vault:skills.namePlaceholder")}
          onChange={(e) => setName(e.target.value)}
          onCompositionStart={nameIme.onCompositionStart}
          onCompositionEnd={nameIme.onCompositionEnd}
        />
      </div>
      <div className="field">
        <label className="field-label-text">{t("vault:skills.descLabel")}</label>
        <input
          type="text"
          value={description}
          placeholder={t("vault:skills.descPlaceholder")}
          onChange={(e) => setDescription(e.target.value)}
          onCompositionStart={descIme.onCompositionStart}
          onCompositionEnd={descIme.onCompositionEnd}
        />
      </div>
      <div className="field">
        <label className="field-label-text">{t("vault:skills.instructionsLabel")}</label>
        <textarea
          rows={5}
          value={instructions}
          placeholder={t("vault:skills.instructionsPlaceholder")}
          onChange={(e) => setInstructions(e.target.value)}
        />
      </div>
    </Modal>
  );
};
