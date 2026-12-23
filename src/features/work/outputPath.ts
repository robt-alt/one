const GENERIC_ARTIFACT_TOP_DIRS = new Set([
  "src",
  "lib",
  "bin",
  "cmd",
  "pkg",
  "app",
  "docs",
  "doc",
  "test",
  "tests",
  "spec",
  "dist",
  "build",
  "out",
  "public",
  "assets",
  "static",
  "scripts",
  "config",
  ".github",
  ".vscode",
  "one-outputs",
]);

function formatLocalYyyyMmDd(epochSeconds?: number): string {
  const d =
    typeof epochSeconds === "number" && epochSeconds > 0
      ? new Date(epochSeconds * 1000)
      : new Date();
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd}`;
}

function sanitizeAsciiSlug(raw: string, maxLen = 40): string {
  return raw
    .replace(/[^A-Za-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .toLowerCase()
    .slice(0, maxLen)
    .replace(/-+$/g, "");
}

function detectSingleAsciiArtifactRoot(artifactPaths: string[]): string | null {
  if (artifactPaths.length === 0) return null;
  let commonTop: string | null = null;
  for (const raw of artifactPaths) {
    const norm = raw.trim().replace(/\\/g, "/").replace(/^\.\//, "");
    const slash = norm.indexOf("/");
    if (slash <= 0 || slash >= norm.length - 1) return null;
    const top = norm.slice(0, slash);
    if (commonTop === null) {
      commonTop = top;
    } else if (commonTop.toLowerCase() !== top.toLowerCase()) {
      return null;
    }
  }
  if (!commonTop) return null;
  if (!/^[A-Za-z0-9._-]+$/.test(commonTop)) return null;
  if (GENERIC_ARTIFACT_TOP_DIRS.has(commonTop.toLowerCase())) return null;
  const slug = sanitizeAsciiSlug(commonTop, 40);
  return /[a-z]/.test(slug) && slug.length >= 2 ? slug : null;
}

/**
 * Derive a deterministic, pure-ASCII English output directory under `one-outputs/YYYY-MM-DD/<slug>`.
 * Prefers a clean single top-level English folder inside the sandbox artifacts (so delivery unwraps
 * cleanly without double nesting), then falls back to an English slug from the title, then `project-<id>`.
 */
export function suggestOneOutputSubdir(
  title: string,
  orderId: string,
  createdAtEpoch: number,
  artifactPaths: string[]
): string {
  const datePart = formatLocalYyyyMmDd(createdAtEpoch);
  const fromArtifacts = detectSingleAsciiArtifactRoot(artifactPaths);
  if (fromArtifacts) {
    return `one-outputs/${datePart}/${fromArtifacts}`;
  }
  const fromTitle = sanitizeAsciiSlug(title, 40);
  if (/[a-z]/.test(fromTitle) && fromTitle.length >= 3) {
    return `one-outputs/${datePart}/${fromTitle}`;
  }
  const idSuffix = orderId.replace(/[^A-Za-z0-9]/g, "").slice(-6).toLowerCase() || "output";
  return `one-outputs/${datePart}/project-${idSuffix}`;
}

export function isAsciiSubdirPath(raw: string): boolean {
  const trimmed = raw.trim();
  return trimmed.length > 0 && /^[A-Za-z0-9._/\\-]+$/.test(trimmed);
}
