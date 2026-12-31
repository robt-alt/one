#!/usr/bin/env node
/**
 * Build a named One desktop installer + Tauri updater artifacts for macOS / Windows / Linux.
 *
 * Primary cross-platform targets (standard single `latest.json` updater flow):
 *   - macos-arm64  : macOS Apple Silicon (aarch64-apple-darwin, Metal)
 *   - macos-x64    : macOS Intel (x86_64-apple-darwin)
 *   - win-x64      : Windows x64 universal (runtime auto-detects GPU Vulkan vs CPU AVX2)
 *   - linux-x64    : Linux x64 (AppImage for auto-update + deb for manual install)
 *
 * Legacy flavor aliases (also supported):
 *   - macos-arm64-metal -> macos-arm64
 *   - macos-x64-cpu     -> macos-x64
 *   - linux-x64-cpu     -> linux-x64
 *   - win-x64-gpu       : Windows x64 pinned to GPU variant
 *   - win-x64-cpu       : Windows x64 pinned to CPU variant
 *
 * Usage:
 *   node scripts/build-variant.mjs --variant macos-arm64 [--target <triple>] [--bundles <list>] [--offline] [--ci]
 */
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const VALID_VARIANTS = {
  "macos-arm64": {
    artifactPrefix: "One-macOS-arm64",
    platformKey: "darwin-aarch64",
    defaultTarget: "aarch64-apple-darwin",
    runtimeVariant: "macos-arm64-metal",
    defaultBundles: "",
  },
  "macos-x64": {
    artifactPrefix: "One-macOS-x64",
    platformKey: "darwin-x86_64",
    defaultTarget: "x86_64-apple-darwin",
    runtimeVariant: "macos-x64-cpu",
    defaultBundles: "",
  },
  "win-x64": {
    artifactPrefix: "One-Windows-x64",
    platformKey: "windows-x86_64",
    defaultTarget: "",
    runtimeVariant: "",
    defaultBundles: "nsis,msi",
  },
  "linux-x64": {
    artifactPrefix: "One-Linux-x64",
    platformKey: "linux-x86_64",
    defaultTarget: "",
    runtimeVariant: "linux-x64-cpu",
    defaultBundles: "appimage,deb",
  },
  // Legacy aliases kept for backwards compatibility
  "macos-arm64-metal": {
    artifactPrefix: "One-macOS-arm64",
    platformKey: "darwin-aarch64",
    defaultTarget: "aarch64-apple-darwin",
    runtimeVariant: "macos-arm64-metal",
    defaultBundles: "",
  },
  "macos-x64-cpu": {
    artifactPrefix: "One-macOS-x64",
    platformKey: "darwin-x86_64",
    defaultTarget: "x86_64-apple-darwin",
    runtimeVariant: "macos-x64-cpu",
    defaultBundles: "",
  },
  "linux-x64-cpu": {
    artifactPrefix: "One-Linux-x64",
    platformKey: "linux-x86_64",
    defaultTarget: "",
    runtimeVariant: "linux-x64-cpu",
    defaultBundles: "appimage,deb",
  },
  "win-x64-gpu": {
    artifactPrefix: "One-Windows-x64-GPU",
    platformKey: "windows-x86_64",
    defaultTarget: "",
    runtimeVariant: "win-x64-gpu",
    defaultBundles: "nsis,msi",
  },
  "win-x64-cpu": {
    artifactPrefix: "One-Windows-x64-CPU",
    platformKey: "windows-x86_64",
    defaultTarget: "",
    runtimeVariant: "win-x64-cpu",
    defaultBundles: "nsis,msi",
  },
};

const args = process.argv.slice(2);
let variant = "";
let bundles = "";
let rustTarget = "";
let offline = false;
let ci = false;

for (let i = 0; i < args.length; i++) {
  if (args[i] === "--variant" && args[i + 1]) {
    variant = args[++i];
  } else if (args[i] === "--bundles" && args[i + 1]) {
    bundles = args[++i];
  } else if (args[i] === "--target" && args[i + 1]) {
    rustTarget = args[++i];
  } else if (args[i] === "--offline") {
    offline = true;
  } else if (args[i] === "--ci") {
    ci = true;
  }
}

if (!variant || !(variant in VALID_VARIANTS)) {
  console.error(
    `Invalid or missing --variant. Expected one of: ${Object.keys(VALID_VARIANTS).join(", ")}`
  );
  process.exit(1);
}

const spec = VALID_VARIANTS[variant];
const effectiveTarget = rustTarget || spec.defaultTarget;
const effectiveBundles = bundles || spec.defaultBundles;
const hasSigningKey = Boolean(
  process.env.TAURI_SIGNING_PRIVATE_KEY && process.env.TAURI_SIGNING_PRIVATE_KEY.trim()
);

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const manifestPath = path.join(rootDir, "src-tauri", "Cargo.toml");
const sidecarConfPath = path.join(rootDir, "src-tauri", "tauri.sidecar.conf.json");

function detectHostTriple() {
  const probe = spawnSync("rustc", ["-vV"], { encoding: "utf8" });
  if (probe.status === 0 && probe.stdout) {
    const match = probe.stdout.match(/^host:\s*(\S+)/m);
    if (match?.[1]) return match[1].trim();
  }
  if (process.platform === "darwin") {
    return process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin";
  }
  if (process.platform === "win32") {
    return "x86_64-pc-windows-msvc";
  }
  return "x86_64-unknown-linux-gnu";
}

const sidecarTriple = effectiveTarget || detectHostTriple();
const isWindowsTarget = sidecarTriple.includes("windows");
const exeSuffix = isWindowsTarget ? ".exe" : "";

console.log(
  `[One] Building embedded Core sidecar one-daemon for target=${sidecarTriple}...`
);
const daemonCargoArgs = [
  "build",
  "--manifest-path",
  manifestPath,
  "--release",
  "--bin",
  "one-daemon",
];
if (effectiveTarget) {
  daemonCargoArgs.push("--target", effectiveTarget);
}
if (offline) {
  daemonCargoArgs.push("--locked", "--offline");
}
const daemonBuildRes = spawnSync("cargo", daemonCargoArgs, {
  cwd: rootDir,
  stdio: "inherit",
});
if (daemonBuildRes.status !== 0) {
  process.exit(daemonBuildRes.status ?? 1);
}

const cargoTargetDirs = [
  process.env.CARGO_TARGET_DIR ? path.resolve(process.env.CARGO_TARGET_DIR) : "",
  path.join(rootDir, "target"),
  path.join(rootDir, "src-tauri", "target"),
].filter(Boolean);

const builtDaemonCandidates = cargoTargetDirs.flatMap((base) =>
  effectiveTarget
    ? [
        path.join(base, effectiveTarget, "release", `one-daemon${exeSuffix}`),
        path.join(base, "release", `one-daemon${exeSuffix}`),
      ]
    : [path.join(base, "release", `one-daemon${exeSuffix}`)]
);
const builtDaemonPath = builtDaemonCandidates.find((p) => fs.existsSync(p));
if (!builtDaemonPath) {
  console.error(
    `[One] Expected compiled sidecar binary not found in:\n  ${builtDaemonCandidates.join("\n  ")}`
  );
  process.exit(1);
}

const binariesDir = path.join(rootDir, "src-tauri", "binaries");
fs.mkdirSync(binariesDir, { recursive: true });
const stagedSidecarPath = path.join(binariesDir, `one-daemon-${sidecarTriple}${exeSuffix}`);
fs.copyFileSync(builtDaemonPath, stagedSidecarPath);
if (!isWindowsTarget) {
  fs.chmodSync(stagedSidecarPath, 0o755);
}
console.log(`[One] Staged sidecar -> ${stagedSidecarPath}`);

const tauriBin = path.join(
  rootDir,
  "node_modules",
  ".bin",
  process.platform === "win32" ? "tauri.cmd" : "tauri"
);

const tauriArgs = ["build", "--config", sidecarConfPath];
if (effectiveTarget) {
  tauriArgs.push("--target", effectiveTarget);
}
if (effectiveBundles) {
  tauriArgs.push("--bundles", effectiveBundles);
}
if (ci) {
  tauriArgs.push("--ci");
}
// Allow local unsigned developer builds to succeed smoothly even though tauri.conf.json
// enables createUpdaterArtifacts for signed CI releases.
if (!hasSigningKey) {
  console.log(
    "[One] TAURI_SIGNING_PRIVATE_KEY is not set; building installers without signed updater bundles."
  );
  tauriArgs.push("--config", JSON.stringify({ bundle: { createUpdaterArtifacts: false } }));
}
if (offline) {
  tauriArgs.push("--", "--locked", "--offline");
}

console.log(
  `[One] Building variant=${variant} target=${effectiveTarget || "host"} (${spec.artifactPrefix})...`
);

const childEnv = { ...process.env };
if (spec.runtimeVariant) {
  childEnv.ONE_RUNTIME_VARIANT = spec.runtimeVariant;
} else {
  delete childEnv.ONE_RUNTIME_VARIANT;
}

const res = spawnSync(tauriBin, tauriArgs, {
  cwd: rootDir,
  stdio: "inherit",
  shell: process.platform === "win32",
  env: childEnv,
});

if (res.status !== 0) {
  process.exit(res.status ?? 1);
}

// Collect clearly named release installers + signed updater artifacts into ./release-artifacts/
const outDir = path.join(rootDir, "release-artifacts");
fs.mkdirSync(outDir, { recursive: true });

// Remove stale artifacts for this variant/platform before writing fresh ones
const prefix = spec.artifactPrefix;
const fragmentName = `updater-fragment-${spec.platformKey}.json`;
for (const existing of fs.readdirSync(outDir)) {
  if (existing.startsWith(prefix) || existing === fragmentName) {
    fs.rmSync(path.join(outDir, existing), { force: true });
  }
}

const bundleDirCandidates = cargoTargetDirs.flatMap((base) =>
  effectiveTarget
    ? [
        path.join(base, effectiveTarget, "release", "bundle"),
        path.join(base, "release", "bundle"),
      ]
    : [path.join(base, "release", "bundle")]
);
const bundleDir =
  bundleDirCandidates.find((p) => fs.existsSync(p)) ||
  path.join(rootDir, "target", "release", "bundle");

// Verify that the embedded `one-daemon` Core sidecar actually landed inside the packaged bundle.
const macAppSidecar = path.join(bundleDir, "macos", "One.app", "Contents", "MacOS", "one-daemon");
if (fs.existsSync(path.join(bundleDir, "macos", "One.app"))) {
  if (!fs.existsSync(macAppSidecar)) {
    console.error(`[One] FATAL: bundled sidecar missing at ${macAppSidecar}`);
    process.exit(1);
  }
  const st = fs.statSync(macAppSidecar);
  if ((st.mode & 0o111) === 0) {
    console.error(`[One] FATAL: bundled sidecar is not executable: ${macAppSidecar}`);
    process.exit(1);
  }
  console.log(`[One] Verified macOS sidecar executable -> ${macAppSidecar}`);
}

function findMatching(subDir, predicate) {
  const fullSub = path.join(bundleDir, subDir);
  if (!fs.existsSync(fullSub)) return null;
  const hit = fs.readdirSync(fullSub).find(predicate);
  return hit ? path.join(fullSub, hit) : null;
}

function copyMatching(subDir, predicate, targetName) {
  const src = findMatching(subDir, predicate);
  if (!src) return null;
  const dst = path.join(outDir, targetName);
  fs.copyFileSync(src, dst);
  console.log(`[One] Packaged -> ${dst}`);
  return dst;
}

// User-facing installers
copyMatching("dmg", (f) => f.endsWith(".dmg"), `${prefix}.dmg`);
const nsisExe = copyMatching("nsis", (f) => f.endsWith(".exe"), `${prefix}-setup.exe`);
copyMatching("msi", (f) => f.endsWith(".msi"), `${prefix}.msi`);
const appImage = copyMatching("appimage", (f) => f.endsWith(".AppImage"), `${prefix}.AppImage`);
copyMatching("deb", (f) => f.endsWith(".deb"), `${prefix}.deb`);

// Updater bundles + signatures for latest.json assembly
let updaterFile = "";
let updaterSigPath = "";

const macTarGz = copyMatching("macos", (f) => f.endsWith(".app.tar.gz"), `${prefix}.app.tar.gz`);
const macTarGzSig = copyMatching(
  "macos",
  (f) => f.endsWith(".app.tar.gz.sig"),
  `${prefix}.app.tar.gz.sig`
);
if (macTarGz && macTarGzSig) {
  updaterFile = path.basename(macTarGz);
  updaterSigPath = macTarGzSig;
}

const nsisSig = copyMatching("nsis", (f) => f.endsWith(".exe.sig"), `${prefix}-setup.exe.sig`);
if (nsisExe && nsisSig) {
  updaterFile = path.basename(nsisExe);
  updaterSigPath = nsisSig;
}

const appImageSig = copyMatching(
  "appimage",
  (f) => f.endsWith(".AppImage.sig"),
  `${prefix}.AppImage.sig`
);
if (appImage && appImageSig) {
  updaterFile = path.basename(appImage);
  updaterSigPath = appImageSig;
}

if (updaterFile && updaterSigPath) {
  const signature = fs.readFileSync(updaterSigPath, "utf8").trim();
  const fragmentPath = path.join(outDir, `updater-fragment-${spec.platformKey}.json`);
  const fragment = {
    platformKey: spec.platformKey,
    filename: updaterFile,
    signature,
  };
  fs.writeFileSync(fragmentPath, `${JSON.stringify(fragment, null, 2)}\n`, "utf8");
  console.log(`[One] Updater manifest fragment -> ${fragmentPath}`);
} else if (hasSigningKey) {
  console.warn(
    `[One] Warning: TAURI_SIGNING_PRIVATE_KEY was set, but no signed updater artifact was found in ${bundleDir}`
  );
}
