import type React from "react";
import { useTranslation } from "react-i18next";
import type {
  DocCollaboratorPresence,
  DocPresenceSummary,
} from "@/features/projectSpace/docPresence";

function collaboratorInitial(c: DocCollaboratorPresence): string {
  const name = c.actorName.trim();
  if (!name) return "?";
  return Array.from(name)[0] || "?";
}

function formatPresenceTooltip(
  summary: DocPresenceSummary,
  currentVersion: number,
  t: (key: string, opts?: Record<string, unknown>) => string
): string {
  const lines = summary.collaborators.map((c) => {
    const status =
      c.source === "composer"
        ? t("projectSpace:presence.statusComposing")
        : c.source === "agent_reading"
          ? t("projectSpace:presence.statusReading")
          : c.source === "remote"
            ? t("projectSpace:presence.statusRemote")
            : t("projectSpace:presence.statusCited");
    const verPart =
      c.citedVersion && currentVersion > 0
        ? c.citedVersion < currentVersion
          ? ` · v${c.citedVersion} (${t("projectSpace:presence.staleShort")})`
          : ` · v${c.citedVersion}`
        : "";
    const roomPart = c.roomName ? ` · ${c.roomName}` : "";
    return `${c.actorName}（${status}${verPart}${roomPart}）`;
  });
  return lines.join("\n");
}

interface DocPresenceDotsProps {
  summary: DocPresenceSummary;
  currentVersion: number;
  maxVisible?: number;
}

/**
 * Compact multi-collaborator colored avatar dots rendered on pinned & tree rows.
 * Each collaborator renders in their assigned color; live `@` / reading states pulse gently.
 */
export const DocPresenceDots: React.FC<DocPresenceDotsProps> = ({
  summary,
  currentVersion,
  maxVisible = 3,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const visible = summary.collaborators.slice(0, maxVisible);
  const overflow = Math.max(0, summary.collaborators.length - visible.length);
  const tip = formatPresenceTooltip(summary, currentVersion, (k, o) =>
    String(t(k as never, o as never))
  );

  return (
    <span className="pdoc-presence-dots" title={tip}>
      {summary.hasStaleCitation && summary.staleMinVersion !== null && (
        <span className="pdoc-stale-pill">
          {t("projectSpace:presence.staleBadge", { version: summary.staleMinVersion })}
        </span>
      )}
      <span className="pdoc-avatar-stack">
        {visible.map((c) => {
          const isLive = c.source === "composer" || c.source === "agent_reading";
          return (
            <span
              key={c.actorId}
              className={`pdoc-actor-dot ${isLive ? "is-live" : ""}`}
              style={{ backgroundColor: c.color }}
            >
              {collaboratorInitial(c)}
            </span>
          );
        })}
        {overflow > 0 && <span className="pdoc-actor-more">+{overflow}</span>}
      </span>
    </span>
  );
};

interface DocPresenceBannerProps {
  summary: DocPresenceSummary;
  currentVersion: number;
  mode?: "reader" | "editWarning";
  onDismiss?: () => void;
}

/**
 * Detailed collaborator citation strip rendered inside the document reader and edit modal,
 * surfacing who is actively referencing this doc and warning when references are on an older version.
 */
export const DocPresenceBanner: React.FC<DocPresenceBannerProps> = ({
  summary,
  currentVersion,
  mode = "reader",
  onDismiss,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);

  if (mode === "editWarning") {
    const names = summary.collaborators.map((c) => c.actorName).join("、");
    return (
      <div className="pdoc-presence-warning">
        <span className="pdoc-presence-warning-dot" style={{ background: summary.primaryColor }} />
        <span>
          {t("projectSpace:presence.editImpactNotice", {
            count: summary.collaborators.length,
            names,
            nextVersion: currentVersion + 1,
          })}
        </span>
      </div>
    );
  }

  return (
    <div className={`pdoc-presence-banner ${summary.hasStaleCitation ? "has-stale" : ""}`}>
      <div className="pdoc-presence-head">
        <span className="pdoc-presence-label">{t("projectSpace:presence.activeCitedBy")}</span>
        {onDismiss && (
          <button
            type="button"
            className="pdoc-presence-dismiss-btn"
            title={t("projectSpace:presence.dismissTip")}
            onClick={onDismiss}
          >
            ✕ {t("projectSpace:presence.dismissBtn")}
          </button>
        )}
      </div>
      <div className="pdoc-presence-pills">
        {summary.collaborators.map((c) => {
          const isLive = c.source === "composer" || c.source === "agent_reading";
          const isStale = Boolean(c.citedVersion && currentVersion > 0 && c.citedVersion < currentVersion);
          const status =
            c.source === "composer"
              ? t("projectSpace:presence.statusComposing")
              : c.source === "agent_reading"
                ? t("projectSpace:presence.statusReading")
                : c.source === "remote"
                  ? t("projectSpace:presence.statusRemote")
                  : t("projectSpace:presence.statusCited");
          return (
            <span
              key={c.actorId}
              className={`pdoc-presence-pill ${isLive ? "is-live" : ""} ${isStale ? "is-stale" : ""}`}
              style={{
                borderColor: `${c.color}44`,
                backgroundColor: `${c.color}12`,
                color: c.color,
              }}
              title={c.roomName ? `${c.actorName} · ${c.roomName}` : c.actorName}
            >
              <span className="pdoc-pill-dot" style={{ backgroundColor: c.color }} />
              <span className="pdoc-pill-name">{c.actorName}</span>
              <span className="pdoc-pill-state">{status}</span>
              {c.citedVersion && (
                <span className="pdoc-pill-ver">v{c.citedVersion}</span>
              )}
            </span>
          );
        })}
      </div>
      {summary.hasStaleCitation && summary.staleMinVersion !== null && (
        <div className="pdoc-presence-stale-note">
          ⚠ {t("projectSpace:presence.staleBannerNote", {
            oldVersion: summary.staleMinVersion,
            currentVersion,
          })}
        </div>
      )}
    </div>
  );
};
