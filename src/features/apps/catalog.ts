import type { AppBrandGlyphKind } from "@/shared/ui/AppBrandIcon";

export type AppCatalogKind = "plugin" | "skill";
export type AppWorkflowScene =
  | "all"
  | "designVideo"
  | "engineering"
  | "knowledge"
  | "data"
  | "marketing";

export interface BuiltinInstalledPluginSpec {
  id: string;
  glyph: AppBrandGlyphKind;
  nameKey: "gitName" | "platformMcpName";
  descKey: "gitDesc" | "platformMcpDesc";
  mcpBacked?: boolean;
  defaultEnabled: boolean;
}

export interface DetectedLocalToolSpec {
  id: string;
  glyph: AppBrandGlyphKind;
  nameKey: "figmaName" | "blenderName";
  descKey: "figmaDesc" | "blenderDesc";
  mcpBacked?: boolean;
}

export interface MarketplaceItemSpec {
  id: string;
  kind: AppCatalogKind;
  scene: Exclude<AppWorkflowScene, "all">;
  glyph: AppBrandGlyphKind;
  mcpBacked?: boolean;
  tagKey: "detected" | "crossCli" | "readOnlySafe" | "mcpProtocol" | "official";
  tagGreen?: boolean;
  /** Translation keys under `apps:builtinPlugins.*` or `apps:marketSkills.*` */
  source: "plugin" | "skill";
  prefix:
    | "figma"
    | "premiere"
    | "penpot"
    | "notion"
    | "postgres"
    | "blender"
    | "prd"
    | "frontendQa"
    | "videoQa"
    | "eventPlan";
}

/**
 * Built-in local-first capabilities always active on the host runtime.
 */
export const BUILTIN_INSTALLED_PLUGINS: readonly BuiltinInstalledPluginSpec[] = [
  {
    id: "builtin:git",
    glyph: "git",
    nameKey: "gitName",
    descKey: "gitDesc",
    defaultEnabled: true,
  },
  {
    id: "builtin:platform-mcp",
    glyph: "penpot",
    nameKey: "platformMcpName",
    descKey: "platformMcpDesc",
    mcpBacked: true,
    defaultEnabled: true,
  },
];

/**
 * Local desktop tools surfaced in the compact discovery bar on 07-A.
 */
export const DETECTED_LOCAL_TOOLS: readonly DetectedLocalToolSpec[] = [
  {
    id: "detect:figma",
    glyph: "figma",
    nameKey: "figmaName",
    descKey: "figmaDesc",
  },
  {
    id: "detect:blender",
    glyph: "blender",
    nameKey: "blenderName",
    descKey: "blenderDesc",
    mcpBacked: true,
  },
];

/**
 * Curated Marketplace catalog (Option A: Plugins + Skills, MCP as subtle protocol metadata).
 * Skill templates install straight into SQLite via `ipc.createSkill`.
 */
export const MARKETPLACE_CATALOG: readonly MarketplaceItemSpec[] = [
  {
    id: "mkt:figma",
    kind: "plugin",
    scene: "designVideo",
    glyph: "figma",
    tagKey: "detected",
    tagGreen: true,
    source: "plugin",
    prefix: "figma",
  },
  {
    id: "mkt:premiere",
    kind: "plugin",
    scene: "designVideo",
    glyph: "premiere",
    tagKey: "official",
    source: "plugin",
    prefix: "premiere",
  },
  {
    id: "mkt:prd",
    kind: "skill",
    scene: "knowledge",
    glyph: "skillSpark",
    tagKey: "crossCli",
    source: "skill",
    prefix: "prd",
  },
  {
    id: "mkt:frontend-qa",
    kind: "skill",
    scene: "engineering",
    glyph: "skillChecklist",
    tagKey: "crossCli",
    source: "skill",
    prefix: "frontendQa",
  },
  {
    id: "mkt:notion",
    kind: "plugin",
    scene: "knowledge",
    glyph: "notion",
    mcpBacked: true,
    tagKey: "mcpProtocol",
    source: "plugin",
    prefix: "notion",
  },
  {
    id: "mkt:postgres",
    kind: "plugin",
    scene: "data",
    glyph: "postgres",
    mcpBacked: true,
    tagKey: "readOnlySafe",
    tagGreen: true,
    source: "plugin",
    prefix: "postgres",
  },
  {
    id: "mkt:video-qa",
    kind: "skill",
    scene: "designVideo",
    glyph: "skillSpark",
    tagKey: "crossCli",
    source: "skill",
    prefix: "videoQa",
  },
  {
    id: "mkt:event-plan",
    kind: "skill",
    scene: "marketing",
    glyph: "skillChecklist",
    tagKey: "crossCli",
    source: "skill",
    prefix: "eventPlan",
  },
];

/**
 * Deterministic Skill glyph selector so installed user Skills alternate crisply between spark & checklist.
 */
export function resolveSkillGlyph(skillId: string, name: string): AppBrandGlyphKind {
  const lower = name.toLowerCase();
  if (
    lower.includes("清单") ||
    lower.includes("checklist") ||
    lower.includes("走查") ||
    lower.includes("预算") ||
    lower.includes("计划")
  ) {
    return "skillChecklist";
  }
  let hash = 0;
  for (let i = 0; i < skillId.length; i += 1) {
    hash = (hash * 31 + skillId.charCodeAt(i)) | 0;
  }
  return Math.abs(hash) % 2 === 0 ? "skillSpark" : "skillChecklist";
}
