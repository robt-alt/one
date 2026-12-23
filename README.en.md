<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="One Logo" width="96" height="96" />

# One

**Turn the AI CLIs already on your machine into your own multi-agent desktop team — for research, planning, writing, files, and code.**

<p>
  <a href="./README.md">简体中文</a> &nbsp;|&nbsp; <b>English</b>
</p>

<p>
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux-2563eb?style=flat-square" alt="Platforms" />
  <img src="https://img.shields.io/badge/Built%20With-Tauri%202%20%2B%20Rust-ea580c?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2 + Rust" />
  <img src="https://img.shields.io/badge/Installer-~13%20MB-10b981?style=flat-square" alt="Lightweight ~13 MB" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-6366f1?style=flat-square" alt="Apache-2.0 License" /></a>
</p>

<p>
  <a href="#-download--quick-start">Download</a> &nbsp;&bull;&nbsp;
  <a href="#-highlights">Highlights</a> &nbsp;&bull;&nbsp;
  <a href="#-supported-ai-engines">Supported CLIs</a> &nbsp;&bull;&nbsp;
  <a href="#-developer-guide">Run from Source</a>
</p>

<br />

<img src=".github/assets/preview-hero.webp" alt="One Multi-Agent Group Chat & Sandboxed Workbench Preview" width="100%" />
<p><sub>Multi-Agent Group Chat Auto-Relay &nbsp;&bull;&nbsp; Sandboxed Collaboration Workbench</sub></p>

</div>

---

**One** is a lightweight, local-first desktop workbench for multi-agent collaboration and isolated task execution across **macOS (Apple Silicon / Intel)**, **Windows (x64)**, and **Linux (x64)**. Instead of juggling windows or paying for yet another subscription, One brings the local AI tools you already use — **Claude Code, Codex, Qoder CLI, Antigravity, DeepSeek, Universal ACP, and Ollama** — into isolated group chats, a shared Project Space, and a sandboxed execution Workbench.

Whether you're doing **deep research, product planning, document writing, data/file organization**, or **software engineering & peer review**, you can assemble custom agent roles in one group chat, let them collaborate and execute safely in isolation, and review every deliverable before it touches your workspace.

> **Why One?**
>
> | Juggling Multiple Windows & Tabs | Working in One |
> |---|---|
> | Copy-pasting context, drafts, and feedback across sessions | **Multi-agent group relay**: Assemble research, planning, writing, coding, or review roles in one shared thread |
> | Worrying an agent will silently overwrite local files or projects | **Sandboxed Workbench**: Read-only research summaries, isolated file sandboxes, and Git Worktrees until you approve delivery |
> | Conclusions lost across scattered chats | **Project Space Docs**: Promote chat outcomes into living Markdown docs referenced via `@` across chats |
> | Hidden or stalled CLI permission prompts | **Native approval pass-through**: Command approvals, file edits, and interactive questions surface directly in the UI |

---

## ✨ Highlights

- **💬 Custom Multi-Role Group Chats with Isolated Context**
  Create any role and personality — Researcher, Planner, Writer, Product Strategist, Engineer, Reviewer, or personal assistant — even on the same CLI engine. Every chat keeps an isolated session with `@` targeting, auto-relay, instant pause, one-click message copy, and local CLI history cloning.
- **🛠️ Universal Isolated Workbench**
  Supports **parallel read-only research & review**, **isolated file sandboxes** for general documents/assets/folders, and **Git Worktrees** for code repositories. Inspect live reasoning, steps, and file previews/diffs, run automated peer review and rework, and deliver only when satisfied.
- **📚 Project Space & Personal Memo**
  Organize nested Markdown docs and folders per project with a WYSIWYG block editor, live outline, and local file preview dock so agents across chats always reference the latest specs; includes a pinned **Personal Memo** for quick notes, screenshots, and `@`-invoked assistants.
- **🔌 Bring Your Own Local AI Tools**
  Zero vendor lock-in. Auto-detects installed CLIs, guides managed installs and terminal login, and supports local models via Ollama or an on-demand built-in small model.
- **⚡ ~13 MB Native App · 100% Local-First**
  Built with **Tauri 2 + Rust** (no Electron bloat). All conversations, project docs, files, and credentials stay on your machine in SQLite, with hot-swappable Chinese/English UI, safe storage maintenance, and signed 3-platform auto-updates.

---

## 📦 Download & Quick Start

Grab the latest installer from [GitHub Releases](https://github.com/robt-alt/one/releases/latest):

| Platform | Recommended Package | Notes |
|---|---|---|
| **macOS (Apple Silicon · M1–M4)** | `One-macOS-arm64.dmg` | Drag to Applications; supports in-app auto-updates |
| **macOS (Intel)** | `One-macOS-x64.dmg` | Drag to Applications; supports in-app auto-updates |
| **Windows (x64)** | `One-Windows-x64-setup.exe` | NSIS per-user installer (no admin prompt, auto-updates); `.msi` also provided |
| **Linux (x64)** | `One-Linux-x64.AppImage` | AppImage (supports auto-updates); `.deb` also provided |

### Get Started in 3 Steps

1. **First-Launch Setup**: Pick the built-in local small model, local Ollama, or an installed CLI as your Group Admin coordinator.
2. **Verify Local Engines**: Open **Settings → Local Engine Status** to inspect ready CLIs (or install/sign in directly).
3. **Collaborate & Deliver**: Create a project group chat in **Chats** for discussion or research; when producing files or edits, approve a Work Order and inspect live progress and previews in **Work** before delivering.

---

## 🧩 Supported AI Engines

| Engine | Integration | Highlights |
|---|---|---|
| **Claude Code** | Bidirectional Control Protocol | Streaming steps, reasoning, tool approvals, and interactive questions |
| **OpenAI Codex** | Codex App Server | Native event stream, reasoning trace, command approvals, and MCP forms |
| **Qoder CLI** | ACP (JSON-RPC stdio) | Live tool trace, read-only review, and permission pass-through |
| **Google Antigravity (Agy)** | ACP (JSON-RPC stdio) | Automatic model discovery, session resume, and interactive permissions |
| **DeepSeek (`dsh`)** | ACP (JSON-RPC stdio) | Native DeepSeek Harness CLI integration |
| **Universal ACP** | ACP (JSON-RPC stdio) | Plug in any ACP-compatible CLI agent |
| **Ollama** | Local HTTP API | Offline local models with zero external traffic |
| **Built-in Local Model** | Managed `llama-server` | Auto-detects host hardware (Metal / Vulkan / CPU) with on-demand download |

---

## 🔒 Privacy & Local Data

All application data (SQLite database, uploads, managed local models, and logs) is stored strictly in your OS standard app-data folder — **never uploaded to any third-party cloud**:

- **macOS**: `~/Library/Application Support/com.one.desktop/`
- **Windows**: `%APPDATA%\com.one.desktop\`
- **Linux**: `~/.local/share/com.one.desktop/`

---

## 🛠️ Developer Guide

<details>
<summary><b>Expand: Run Locally from Source</b></summary>

### Prerequisites

- **Node.js 22+**, **Rust Stable (`cargo`)**
- **Linux**: `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`

### Run in Development

```bash
npm install
npm run tauri dev
```

</details>

---

## 📄 License

Licensed under the [Apache License 2.0](./LICENSE).
