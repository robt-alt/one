#!/usr/bin/env node
/**
 * Synchronize version across package.json, src-tauri/tauri.conf.json, and src-tauri/Cargo.toml.
 *
 * Usage:
 *   npm run version:bump -- 0.1.1
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const nextVersion = (process.argv[2] || "").replace(/^v/i, "").trim();
if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(nextVersion)) {
  console.error("Usage: node scripts/bump-version.mjs <semver>  (e.g. 0.1.1)");
  process.exit(1);
}

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

// 1. package.json
const pkgPath = path.join(rootDir, "package.json");
const pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8"));
pkg.version = nextVersion;
fs.writeFileSync(pkgPath, `${JSON.stringify(pkg, null, 2)}\n`, "utf8");

// 2. src-tauri/tauri.conf.json
const tauriConfPath = path.join(rootDir, "src-tauri", "tauri.conf.json");
const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, "utf8"));
tauriConf.version = nextVersion;
fs.writeFileSync(tauriConfPath, `${JSON.stringify(tauriConf, null, 2)}\n`, "utf8");

// 3. src-tauri/Cargo.toml (first package version line only)
const cargoPath = path.join(rootDir, "src-tauri", "Cargo.toml");
const cargoRaw = fs.readFileSync(cargoPath, "utf8");
const cargoNext = cargoRaw.replace(
  /^(\[package\][\s\S]*?^version\s*=\s*")[^"]+(")/m,
  `$1${nextVersion}$2`
);
if (cargoNext === cargoRaw) {
  console.error(`[One] Failed to update [package] version in ${cargoPath}`);
  process.exit(1);
}
fs.writeFileSync(cargoPath, cargoNext, "utf8");

console.log(`[One] Synced version to ${nextVersion} across package.json, tauri.conf.json, Cargo.toml.`);
