#!/usr/bin/env node
/**
 * Cross-platform Tauri dev preflight:
 * 1. Build the local `one-daemon` binary into `src-tauri/target/debug/one-daemon[.exe]` so the
 *    thin desktop shell (`CoreProxy`) can immediately discover/spawn it during `npm run tauri dev`.
 * 2. Launch the Vite dev server (`npm run dev`) and forward termination signals cleanly.
 */
import { spawn, spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const manifestPath = path.join(rootDir, "src-tauri", "Cargo.toml");

console.log("[One:dev] Ensuring debug one-daemon binary is up to date...");
const buildArgs = ["build", "--manifest-path", manifestPath, "--bin", "one-daemon"];
if (process.env.CARGO_NET_OFFLINE === "true") {
  buildArgs.push("--offline");
}
const buildRes = spawnSync("cargo", buildArgs, {
  cwd: rootDir,
  stdio: "inherit",
});
if (buildRes.status !== 0) {
  process.exit(buildRes.status ?? 1);
}

const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
const vite = spawn(npmCmd, ["run", "dev"], {
  cwd: rootDir,
  stdio: "inherit",
  shell: process.platform === "win32",
});

for (const sig of ["SIGINT", "SIGTERM"]) {
  process.on(sig, () => {
    if (!vite.killed) {
      vite.kill(sig);
    }
  });
}

vite.on("exit", (code) => {
  process.exit(code ?? 0);
});
