import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { ApprovalPolicy, InterruptionRecoveryMode } from "@/shared/types/domain";
import { Select } from "@/shared/ui/Select";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";

/**
 * 05-B · Settings: Chief & Rules (`features/settings/`).
 * Pure collaboration & execution guardrails; local GGUF & Ollama runtime management
 * lives unified inside `Team -> CLI Access` (`LocalModelsModal`).
 */
export const SettingsSecretarySection: React.FC = () => {
  const { t } = useTranslation(["settings", "common", "work"]);
  const settings = useAppStore((s) => s.settings);
  const openTeamLocalModels = useAppStore((s) => s.openTeamLocalModels);
  const toast = useAppStore((s) => s.toast);

  const [autoRelay, setAutoRelay] = useState(settings.default_auto_relay);
  const [maxHops, setMaxHops] = useState(
    settings.default_max_hops > 0 ? String(settings.default_max_hops) : ""
  );
  const [docCiteTtl, setDocCiteTtl] = useState(String(settings.doc_citation_ttl_minutes ?? 30));
  const [workAutonomy, setWorkAutonomy] = useState<ApprovalPolicy>(
    settings.work_autonomy_policy || "gate_start_and_deliver"
  );
  const [maxActiveSessions, setMaxActiveSessions] = useState(
    String(settings.max_active_sessions ?? 10)
  );
  const [defaultAgentTaskLimit, setDefaultAgentTaskLimit] = useState(
    String(settings.default_agent_task_limit ?? 3)
  );
  const [recoveryMode, setRecoveryMode] = useState<InterruptionRecoveryMode>(
    settings.interruption_recovery_mode === "manual" ? "manual" : "smart_auto"
  );
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setAutoRelay(settings.default_auto_relay);
    setMaxHops(settings.default_max_hops > 0 ? String(settings.default_max_hops) : "");
    setDocCiteTtl(String(settings.doc_citation_ttl_minutes ?? 30));
    setWorkAutonomy(settings.work_autonomy_policy || "gate_start_and_deliver");
    setMaxActiveSessions(String(settings.max_active_sessions ?? 10));
    setDefaultAgentTaskLimit(String(settings.default_agent_task_limit ?? 3));
    setRecoveryMode(
      settings.interruption_recovery_mode === "manual" ? "manual" : "smart_auto"
    );
  }, [settings]);

  const handleToggleAutoRelay = async (next: boolean) => {
    setAutoRelay(next);
    try {
      await ipc.updateSettings({ default_auto_relay: next });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleWorkAutonomyChange = async (nextPolicy: ApprovalPolicy) => {
    setWorkAutonomy(nextPolicy);
    try {
      await ipc.updateSettings({ work_autonomy_policy: nextPolicy });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleRecoveryModeChange = async (nextMode: InterruptionRecoveryMode) => {
    setRecoveryMode(nextMode);
    try {
      await ipc.updateSettings({ interruption_recovery_mode: nextMode });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleSaveNumericDefaults = async () => {
    setSaving(true);
    try {
      const parsedTtl = docCiteTtl.trim() === "" ? 0 : Number(docCiteTtl);
      const safeTtl = Number.isFinite(parsedTtl)
        ? Math.max(0, Math.min(1440, Math.floor(parsedTtl)))
        : 30;
      const parsedGlobalCap = Number(maxActiveSessions);
      const safeGlobalCap = Number.isFinite(parsedGlobalCap)
        ? Math.max(1, Math.min(64, Math.floor(parsedGlobalCap)))
        : 10;
      const parsedAgentCap = Number(defaultAgentTaskLimit);
      const safeAgentCap = Number.isFinite(parsedAgentCap)
        ? Math.max(1, Math.min(32, Math.floor(parsedAgentCap)))
        : 3;
      await ipc.updateSettings({
        default_auto_relay: autoRelay,
        default_max_hops: Math.max(0, Number(maxHops || 0)),
        doc_citation_ttl_minutes: safeTtl,
        work_autonomy_policy: workAutonomy,
        max_active_sessions: safeGlobalCap,
        default_agent_task_limit: safeAgentCap,
        interruption_recovery_mode: recoveryMode,
      });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="set2-section-stack">
      <header className="set2-stage-header">
        <h1>{t("settings:v2.navSecretary")}</h1>
        <p>{t("settings:v2.secretarySubtitle")}</p>
      </header>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("settings:v2.secretarySection")}</h2>
          <span>{t("settings:v2.secretaryRightHint")}</span>
        </div>

        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.workAutonomyLabel")}</strong>
              <span>{String(t(`work:policy.${workAutonomy}_desc` as never))}</span>
            </div>
            <div style={{ width: 210 }}>
              <Select
                value={workAutonomy}
                onChange={(v) => void handleWorkAutonomyChange(v as ApprovalPolicy)}
                options={[
                  { value: "supervised", label: t("work:policy.supervised") },
                  { value: "per_stage", label: t("work:policy.per_stage") },
                  {
                    value: "gate_start_and_deliver",
                    label: t("work:policy.gate_start_and_deliver"),
                  },
                  { value: "sandbox_auto", label: t("work:policy.sandbox_auto") },
                  { value: "full_auto", label: t("work:policy.full_auto") },
                ]}
              />
            </div>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.relayLabel")}</strong>
              <span>{t("settings:defaults.relayCheck")}</span>
            </div>
            <ToggleSwitch
              checked={autoRelay}
              ariaLabel={t("settings:defaults.relayLabel")}
              onChange={(next) => void handleToggleAutoRelay(next)}
            />
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.maxHopsLabel")}</strong>
              <span>{t("settings:defaults.maxHopsHint")}</span>
            </div>
            <div className="set2-inline-input-group">
              <input
                type="number"
                className="set2-num-input"
                min={0}
                max={50}
                value={maxHops}
                placeholder={t("settings:defaults.maxHopsPlaceholder")}
                onChange={(e) => setMaxHops(e.target.value)}
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={saving}
                onClick={() => void handleSaveNumericDefaults()}
              >
                {t("common:actions.save")}
              </button>
            </div>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.docCitationTtlLabel")}</strong>
              <span>{t("settings:defaults.docCitationTtlHint")}</span>
            </div>
            <div className="set2-inline-input-group">
              {[10, 30, 60, 0].map((preset) => {
                const active = Number(docCiteTtl || 0) === preset && docCiteTtl.trim() !== "";
                return (
                  <button
                    key={preset}
                    type="button"
                    className={`pspace-cat-pill ${active ? "active" : ""}`}
                    onClick={() => setDocCiteTtl(String(preset))}
                  >
                    {preset === 0
                      ? t("settings:defaults.ttlNever")
                      : t("settings:defaults.ttlPreset", { mins: preset })}
                  </button>
                );
              })}
              <button
                type="button"
                className="btn btn-sm"
                disabled={saving}
                onClick={() => void handleSaveNumericDefaults()}
              >
                {t("common:actions.save")}
              </button>
            </div>
          </div>
        </div>
      </section>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("settings:defaults.concurrencySection")}</h2>
          <span>{t("settings:defaults.concurrencyHint")}</span>
        </div>

        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.maxActiveSessionsLabel")}</strong>
              <span>{t("settings:defaults.maxActiveSessionsHint")}</span>
            </div>
            <div className="set2-inline-input-group">
              <input
                type="number"
                className="set2-num-input"
                min={1}
                max={64}
                value={maxActiveSessions}
                onChange={(e) => setMaxActiveSessions(e.target.value)}
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={saving}
                onClick={() => void handleSaveNumericDefaults()}
              >
                {t("common:actions.save")}
              </button>
            </div>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.defaultAgentTaskLimitLabel")}</strong>
              <span>{t("settings:defaults.defaultAgentTaskLimitHint")}</span>
            </div>
            <div className="set2-inline-input-group">
              <input
                type="number"
                className="set2-num-input"
                min={1}
                max={32}
                value={defaultAgentTaskLimit}
                onChange={(e) => setDefaultAgentTaskLimit(e.target.value)}
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={saving}
                onClick={() => void handleSaveNumericDefaults()}
              >
                {t("common:actions.save")}
              </button>
            </div>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.interruptionRecoveryLabel")}</strong>
              <span>{t("settings:defaults.interruptionRecoveryHint")}</span>
            </div>
            <div style={{ width: 220 }}>
              <Select
                value={recoveryMode}
                onChange={(v) => void handleRecoveryModeChange(v as InterruptionRecoveryMode)}
                options={[
                  {
                    value: "smart_auto",
                    label: t("settings:defaults.recoverySmartAuto"),
                  },
                  {
                    value: "manual",
                    label: t("settings:defaults.recoveryManual"),
                  },
                ]}
              />
            </div>
          </div>
        </div>
      </section>

      <section className="set2-block">
        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:v2.localModelsMovedTitle")}</strong>
              <span>{t("settings:v2.localModelsMovedDesc")}</span>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => openTeamLocalModels("gguf")}
            >
              {t("settings:v2.localModelsMovedBtn")}
            </button>
          </div>
        </div>
      </section>
    </div>
  );
};
