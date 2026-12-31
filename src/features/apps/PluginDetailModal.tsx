import { useCallback, useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { ipc } from "@/shared/api/ipcClient";
import type {
  Agent,
  AgentPluginGrantRow,
  InstalledPluginView,
  PluginConnectionDiagnostic,
  PluginGrantPolicy,
  PluginRuntimeStatus,
} from "@/shared/types/domain";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";

export interface PluginDetailModalProps {
  plugin: InstalledPluginView;
  spaceId: string;
  agents: Agent[];
  initialDiagnostic?: PluginConnectionDiagnostic;
  onClose: () => void;
  onPluginMutated: () => Promise<void>;
  onDiagnosticUpdated: (pluginId: string, diag: PluginConnectionDiagnostic) => void;
  onToast: (message: string) => void;
}

const GRANT_POLICY_OPTIONS: { value: PluginGrantPolicy; label: string; hint: string }[] = [
  { value: "smart", label: "智能按需（默认）", hint: "仅在意图相关时召回并按需加载" },
  { value: "always", label: "始终启用", hint: "新回合自动注入 Skill 指引并开放调用" },
  { value: "manual", label: "手动显式调用", hint: "仅用户 @ 提及或显式指定时生效" },
  { value: "workflow_only", label: "仅工作流可用", hint: "普通对话隐藏，仅自动化工作流节点可用" },
  { value: "disabled", label: "已禁用（即时吊销）", hint: "立即拦截所有后续调用并取消运行中读请求" },
];

function formatRiskBadge(risk: string): { label: string; tone: "neutral" | "warn" } {
  const norm = risk.trim().toLowerCase();
  if (!norm || norm === "read_only" || norm === "read" || norm === "readonly") {
    return { label: "只读", tone: "neutral" };
  }
  if (norm.includes("external") || norm.includes("high") || norm.includes("destructive")) {
    return { label: "外部写入", tone: "warn" };
  }
  return { label: "写入", tone: "warn" };
}

/**
 * Single-responsibility Plugin Bundle Detail, Diagnostics & Agent Grant Matrix Modal (Slice 2B-4).
 * Covers hybrid bundle inspection (`A14` / `A42`), live MCP diagnostics + one-click reconnect (`A04`),
 * per-Agent whole-package grant policy matrix with instant `grant_revision` revocation (`A03` / `A05`),
 * and space-isolated `config_json` editing (`A273`).
 */
export const PluginDetailModal: React.FC<PluginDetailModalProps> = ({
  plugin,
  spaceId,
  agents,
  initialDiagnostic,
  onClose,
  onPluginMutated,
  onDiagnosticUpdated,
  onToast,
}) => {
  const { t } = useTranslation(["apps", "common"]);
  const [grants, setGrants] = useState<AgentPluginGrantRow[]>([]);
  const [runtimeRows, setRuntimeRows] = useState<PluginRuntimeStatus[]>([]);
  const [diagnostic, setDiagnostic] = useState<PluginConnectionDiagnostic | undefined>(
    initialDiagnostic
  );
  const [grantRevision, setGrantRevision] = useState<number>(plugin.grant_revision ?? 0);
  const [loadingGrants, setLoadingGrants] = useState(true);
  const [busyAgentId, setBusyAgentId] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState<"toggle" | "diagnose" | "reconnect" | "stop" | "config" | null>(
    null
  );
  const [configDraft, setConfigDraft] = useState<string>(plugin.config_json || "{}");
  const [configError, setConfigError] = useState<string | null>(null);

  useEffect(() => {
    setConfigDraft(plugin.config_json || "{}");
    setConfigError(null);
    if (typeof plugin.grant_revision === "number") {
      setGrantRevision(plugin.grant_revision);
    }
  }, [plugin.plugin_id, plugin.config_json, plugin.grant_revision]);

  useEffect(() => {
    if (initialDiagnostic) {
      setDiagnostic(initialDiagnostic);
    }
  }, [initialDiagnostic]);

  const loadLiveState = useCallback(async () => {
    setLoadingGrants(true);
    try {
      const [grantList, rtList, rev] = await Promise.all([
        ipc.listAgentPluginGrants({ spaceId }).catch(() => [] as AgentPluginGrantRow[]),
        ipc.listPluginRuntimeStatus(spaceId).catch(() => [] as PluginRuntimeStatus[]),
        ipc.getSpaceGrantRevision(spaceId).catch(() => plugin.grant_revision ?? 0),
      ]);
      setGrants(
        Array.isArray(grantList)
          ? grantList.filter((g) => g.plugin_id === plugin.plugin_id)
          : []
      );
      setRuntimeRows(
        Array.isArray(rtList)
          ? rtList.filter((r) => r.plugin_id === plugin.plugin_id)
          : []
      );
      if (typeof rev === "number") {
        setGrantRevision(rev);
      }
    } finally {
      setLoadingGrants(false);
    }
  }, [plugin.grant_revision, plugin.plugin_id, spaceId]);

  useEffect(() => {
    void loadLiveState();
  }, [loadLiveState]);

  const policyByAgent = useMemo(() => {
    const map = new Map<string, PluginGrantPolicy>();
    for (const row of grants) {
      map.set(row.agent_id, row.policy);
    }
    return map;
  }, [grants]);

  const permanentAgents = useMemo(
    () => agents.filter((a) => !a.ephemeral_order_id),
    [agents]
  );

  const handleToggleEnabled = async (next: boolean) => {
    if (busyAction) return;
    setBusyAction("toggle");
    try {
      await ipc.setSpacePluginEnabled(plugin.plugin_id, next, { spaceId });
      await Promise.all([onPluginMutated(), loadLiveState()]);
      onToast(
        next
          ? `${plugin.name} 已在当前空间启用`
          : `${plugin.name} 已在当前空间禁用并即时停止旧回合权限`
      );
    } catch (e) {
      onToast((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  };

  const handlePolicyChange = async (agent: Agent, nextPolicy: PluginGrantPolicy) => {
    if (busyAgentId) return;
    setBusyAgentId(agent.id);
    try {
      const saved = await ipc.setAgentPluginGrant(agent.id, plugin.plugin_id, nextPolicy, spaceId);
      setGrants((prev) => [
        ...prev.filter((g) => g.agent_id !== agent.id),
        saved,
      ]);
      await Promise.all([onPluginMutated(), loadLiveState()]);
      const chosen = GRANT_POLICY_OPTIONS.find((o) => o.value === nextPolicy);
      onToast(`${agent.name} · ${plugin.name} 已设为「${chosen?.label ?? nextPolicy}」`);
    } catch (e) {
      onToast((e as Error).message);
    } finally {
      setBusyAgentId(null);
    }
  };

  const handleDiagnose = async () => {
    if (busyAction) return;
    setBusyAction("diagnose");
    try {
      const diag = await ipc.diagnosePluginConnection(plugin.plugin_id, spaceId);
      setDiagnostic(diag);
      onDiagnosticUpdated(plugin.plugin_id, diag);
      await Promise.all([onPluginMutated(), loadLiveState()]);
    } catch (e) {
      onToast((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  };

  const handleReconnect = async () => {
    if (busyAction) return;
    setBusyAction("reconnect");
    try {
      const diag = await ipc.reconnectPlugin(plugin.plugin_id, spaceId);
      setDiagnostic(diag);
      onDiagnosticUpdated(plugin.plugin_id, diag);
      await Promise.all([onPluginMutated(), loadLiveState()]);
      onToast(`${plugin.name} · ${diag.summary}`);
    } catch (e) {
      onToast((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  };

  const handleStopRuntime = async () => {
    if (busyAction) return;
    setBusyAction("stop");
    try {
      const stopped = await ipc.stopPluginRuntime(plugin.plugin_id, spaceId);
      await loadLiveState();
      onToast(`已停止 ${stopped} 个运行中的插件进程（当前空间）`);
    } catch (e) {
      onToast((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  };

  const handleSaveConfig = async () => {
    if (busyAction) return;
    const trimmed = configDraft.trim() || "{}";
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
        setConfigError("配置必须是 JSON 对象（例如 {\"env\": {\"API_TOKEN\": \"...\"}}）");
        return;
      }
      setConfigError(null);
    } catch (err) {
      setConfigError(`JSON 格式无效：${(err as Error).message}`);
      return;
    }
    setBusyAction("config");
    try {
      await ipc.setSpacePluginEnabled(plugin.plugin_id, plugin.enabled, {
        spaceId,
        configJson: trimmed,
      });
      await Promise.all([onPluginMutated(), loadLiveState()]);
      onToast("当前空间独立配置已保存并自动轮换隔离实例");
    } catch (e) {
      onToast((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  };

  const contributedSkills = plugin.skills ?? [];
  const contributedWorkflows = plugin.workflows ?? [];
  const isHybrid =
    (contributedSkills.length > 0 ? 1 : 0) +
      (plugin.capabilities.length > 0 || plugin.has_mcp_runtime ? 1 : 0) +
      (contributedWorkflows.length > 0 ? 1 : 0) >
    1;
  const hasRunningRuntime = runtimeRows.some((r) => r.state === "running");

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={plugin.name}
      onClick={onClose}
    >
      <div
        className="modal-card plugin-detail-modal"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <div className="plugin-detail-head-copy">
            <div className="plugin-detail-title-row">
              <h3>{plugin.name}</h3>
              <span className="apps-pill-neutral">v{plugin.version}</span>
              {isHybrid && <span className="apps-pill-proto">混合包</span>}
              {plugin.has_mcp_runtime && <span className="apps-pill-proto">MCP</span>}
            </div>
            <p className="plugin-detail-sub">
              <code>{plugin.plugin_id}</code> · 来源 {plugin.source_kind} · 权限修订版 #
              {grantRevision}
            </p>
          </div>
          <div className="plugin-detail-head-actions">
            <ToggleSwitch
              checked={plugin.enabled}
              disabled={busyAction === "toggle"}
              ariaLabel={t("apps:card.toggleLabel", { name: plugin.name })}
              onChange={(next) => void handleToggleEnabled(next)}
            />
            <button
              type="button"
              className="btn-icon"
              onClick={onClose}
              aria-label={t("common:actions.close")}
            >
              ×
            </button>
          </div>
        </div>

        <div className="modal-body plugin-detail-body">
          {plugin.description && (
            <p className="plugin-detail-desc">{plugin.description}</p>
          )}

          {plugin.categories && plugin.categories.length > 0 && (
            <div className="plugin-detail-tags">
              {plugin.categories.map((cat) => (
                <span key={cat} className="apps-pill-subtle">
                  #{cat}
                </span>
              ))}
            </div>
          )}

          {/* 1. Connection Diagnostics & Live Runtime Pool */}
          <section className="plugin-detail-section">
            <div className="plugin-detail-sec-head">
              <h4>运行与连接诊断</h4>
              {plugin.has_mcp_runtime && (
                <div className="plugin-detail-inline-btns">
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={busyAction !== null || !plugin.enabled}
                    onClick={() => void handleDiagnose()}
                  >
                    {busyAction === "diagnose" ? "检测中…" : "连接检测"}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={busyAction !== null || !plugin.enabled}
                    onClick={() => void handleReconnect()}
                  >
                    {busyAction === "reconnect" ? "重连中…" : "一键重连"}
                  </button>
                  {hasRunningRuntime && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busyAction !== null}
                      onClick={() => void handleStopRuntime()}
                    >
                      停止进程
                    </button>
                  )}
                </div>
              )}
            </div>

            {plugin.has_mcp_runtime ? (
              <div className="plugin-diag-box">
                <div className="plugin-diag-row">
                  <span
                    className={`apps-status-dot ${
                      !plugin.enabled
                        ? "is-muted"
                        : diagnostic
                          ? diagnostic.reachable
                            ? "is-ok"
                            : "is-warn"
                          : plugin.connection_status === "offline"
                            ? "is-warn"
                            : "is-ok"
                    }`}
                  />
                  <strong>
                    {!plugin.enabled
                      ? "当前空间未启用"
                      : diagnostic
                        ? diagnostic.summary
                        : plugin.connection_status === "offline"
                          ? "服务离线，请点击一键重连"
                          : "按需休眠 / 就绪（首次调用自动唤醒）"}
                  </strong>
                </div>
                {diagnostic?.suggestion && (
                  <p className="plugin-diag-hint">{diagnostic.suggestion}</p>
                )}
                {plugin.mcp_command && (
                  <div className="plugin-diag-cmd">
                    <span>命令：</span>
                    <code>{plugin.mcp_command}</code>
                  </div>
                )}
                {runtimeRows.length > 0 && (
                  <div className="plugin-runtime-list">
                    {runtimeRows.map((rt, idx) => (
                      <div
                        key={`${rt.isolation_scope}-${idx}`}
                        className="plugin-runtime-chip"
                      >
                        <span>{rt.state}</span>
                        <span>· {rt.lifecycle}</span>
                        <span>· {rt.concurrency_mode}</span>
                        {rt.pid ? <span>· PID {rt.pid}</span> : null}
                        <span>· 活跃请求 {rt.active_requests}</span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            ) : (
              <p className="plugin-detail-muted">
                纯声明式 / Skill 插件，无需外部 MCP 进程连接，跨底座（Claude / Codex / Agy）自动复用。
              </p>
            )}
          </section>

          {/* 2. Bundle Contributions (Skills + MCP Tools + Workflows) */}
          <section className="plugin-detail-section">
            <div className="plugin-detail-sec-head">
              <h4>
                插件包能力清单（{contributedSkills.length} Skill · {plugin.capabilities.length} 工具
                {contributedWorkflows.length > 0 ? ` · ${contributedWorkflows.length} 工作流` : ""}）
              </h4>
            </div>

            {contributedSkills.length === 0 &&
            plugin.capabilities.length === 0 &&
            contributedWorkflows.length === 0 ? (
              <p className="plugin-detail-muted">
                暂未声明具体能力；若为本地 MCP 服务，可尝试「一键重连」或重新导入时勾选探测工具。
              </p>
            ) : (
              <div className="plugin-cap-list">
                {contributedSkills.map((sk) => (
                  <div key={`skill-${sk.id}`} className="plugin-cap-item">
                    <div className="plugin-cap-head">
                      <strong>{sk.name}</strong>
                      <span className="apps-pill-neutral">Skill</span>
                    </div>
                    <p>{sk.description || sk.instructions.slice(0, 110)}</p>
                  </div>
                ))}

                {plugin.capabilities.map((cap) => {
                  const risk = formatRiskBadge(cap.risk_level);
                  return (
                    <div key={`cap-${cap.id}`} className="plugin-cap-item">
                      <div className="plugin-cap-head">
                        <strong>{cap.name}</strong>
                        <span className="apps-pill-proto">MCP 工具</span>
                        <span
                          className={
                            risk.tone === "warn" ? "apps-pill-warn" : "apps-pill-subtle"
                          }
                        >
                          {risk.label}
                        </span>
                        {cap.verify_tool && (
                          <span className="apps-pill-green">
                            核实工具: {cap.verify_tool}
                          </span>
                        )}
                      </div>
                      <p>{cap.description || cap.id}</p>
                    </div>
                  );
                })}

                {contributedWorkflows.map((wf) => (
                  <div key={`wf-${wf}`} className="plugin-cap-item">
                    <div className="plugin-cap-head">
                      <strong>{wf}</strong>
                      <span className="apps-pill-neutral">工作流模板</span>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* 3. Per-Agent Whole-Package Grant Matrix */}
          <section className="plugin-detail-section">
            <div className="plugin-detail-sec-head">
              <h4>智能体整包授权矩阵（当前空间）</h4>
              <span className="plugin-detail-muted">
                修改立即生效并递增修订版，已运行旧回合即时拦截
              </span>
            </div>

            {loadingGrants ? (
              <p className="plugin-detail-muted">正在加载授权策略…</p>
            ) : permanentAgents.length === 0 ? (
              <p className="plugin-detail-muted">暂无常驻智能体。</p>
            ) : (
              <div className="plugin-grant-matrix">
                {permanentAgents.map((agent) => {
                  const currentPolicy: PluginGrantPolicy =
                    policyByAgent.get(agent.id) ?? "smart";
                  return (
                    <div key={agent.id} className="plugin-grant-row">
                      <div className="plugin-grant-agent">
                        <span className="plugin-grant-emoji" aria-hidden="true">
                          {agent.avatar_emoji || "🤖"}
                        </span>
                        <div className="plugin-grant-agent-copy">
                          <strong>{agent.name}</strong>
                          <span>
                            {agent.provider}
                            {agent.title ? ` · ${agent.title}` : ""}
                          </span>
                        </div>
                      </div>
                      <select
                        className="plugin-grant-select"
                        aria-label={`${agent.name} 授权策略`}
                        value={currentPolicy}
                        disabled={busyAgentId === agent.id}
                        onChange={(e) =>
                          void handlePolicyChange(
                            agent,
                            e.target.value as PluginGrantPolicy
                          )
                        }
                      >
                        {GRANT_POLICY_OPTIONS.map((opt) => (
                          <option key={opt.value} value={opt.value} title={opt.hint}>
                            {opt.label}
                          </option>
                        ))}
                      </select>
                    </div>
                  );
                })}
              </div>
            )}
          </section>

          {/* 4. Space-Isolated Config / Credentials JSON */}
          <details className="plugin-detail-section plugin-config-details">
            <summary>当前空间隔离配置 / 凭据（config_json）</summary>
            <div className="plugin-config-editor">
              <p className="plugin-detail-muted">
                仅在当前空间生效，不同空间的环境变量与运行进程完全隔离（例如{" "}
                <code>{'{"env":{"API_TOKEN":"..."}}'}</code>）。
              </p>
              <textarea
                rows={4}
                value={configDraft}
                onChange={(e) => setConfigDraft(e.target.value)}
                spellCheck={false}
              />
              {configError && <p className="plugin-config-error">{configError}</p>}
              <div className="plugin-config-actions">
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={busyAction === "config"}
                  onClick={() => void handleSaveConfig()}
                >
                  {busyAction === "config" ? "保存中…" : "保存空间配置"}
                </button>
              </div>
            </div>
          </details>
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-primary" onClick={onClose}>
            完成
          </button>
        </div>
      </div>
    </div>
  );
};
