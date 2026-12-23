import type { TFunction } from "i18next";
import type { Message } from "@/shared/types/domain";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyTFunction = TFunction<any, any>;

/**
 * Resolve a persisted message's display text in the active UI locale.
 * Platform-generated system/error/notice messages carry `meta.sys_code` + `meta.sys_params`
 * so switching UI language translates them seamlessly while keeping `msg.content` as fallback.
 */
export function formatMessageText(msg: Message, t: AnyTFunction): string {
  const meta = msg.meta || {};
  const sysCode = typeof meta.sys_code === "string" ? meta.sys_code.trim() : "";
  if (sysCode) {
    const rawParams =
      meta.sys_params && typeof meta.sys_params === "object"
        ? { ...(meta.sys_params as Record<string, unknown>) }
        : {};

    // Translate nested structured provider error code via `errors.json` when present.
    if (typeof rawParams.error_code === "string" && rawParams.error_code.trim()) {
      const errCode = rawParams.error_code.trim();
      const errParams =
        rawParams.error_params && typeof rawParams.error_params === "object"
          ? (rawParams.error_params as Record<string, unknown>)
          : {};
      const translatedErr = t(`errors:${errCode}`, {
        ...errParams,
        detail: typeof rawParams.error === "string" ? rawParams.error : "",
        defaultValue: "",
      });
      if (typeof translatedErr === "string" && translatedErr.length > 0) {
        rawParams.error = translatedErr;
      }
    }

    const rendered = t(`chat:sysMsg.${sysCode}`, {
      ...rawParams,
      defaultValue: "",
    });
    if (typeof rendered === "string" && rendered.length > 0) {
      return rendered;
    }
  }
  if (Boolean(meta.is_reroute)) {
    const targetRole =
      typeof meta.reroute_target_role === "string" ? meta.reroute_target_role : "";
    return targetRole
      ? t("chat:message.rerouteToRole", { role: getAgentRoleLabel(targetRole, t) })
      : t("chat:message.rerouteGeneric");
  }
  const hasLearningMeta =
    (Array.isArray(meta.learned) && meta.learned.length > 0) ||
    (Array.isArray(meta.suggested_learnings) && meta.suggested_learnings.length > 0);
  if (hasLearningMeta && /\[LEARN\s*[:：]/i.test(msg.content)) {
    return stripLegacyLearnDirectiveLines(msg.content);
  }
  return msg.content;
}

const LEGACY_LEARN_LINE_RE = /^\s*\[LEARN\s*[:：]\s*[^\]]+?\s*\]\s*.+?\s*$/i;

function stripLegacyLearnDirectiveLines(content: string): string {
  let inFence = false;
  const kept: string[] = [];
  for (const line of content.split("\n")) {
    if (line.trimStart().startsWith("```")) {
      inFence = !inFence;
      kept.push(line);
      continue;
    }
    if (!inFence && LEGACY_LEARN_LINE_RE.test(line)) {
      continue;
    }
    kept.push(line);
  }
  const cleaned = kept.join("\n").replace(/\n{3,}/g, "\n\n").trim();
  return cleaned || content;
}
