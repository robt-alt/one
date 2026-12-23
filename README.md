<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="One Logo" width="96" height="96" />

# One

**把你本机已有的 AI CLI 变成一支可自由分工、可隔离执行、可审阅交付的专属多智能体团队**

<p>
  <b>简体中文</b> &nbsp;|&nbsp; <a href="./README.en.md">English</a>
</p>

<p>
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux-2563eb?style=flat-square" alt="Platforms" />
  <img src="https://img.shields.io/badge/Built%20With-Tauri%202%20%2B%20Rust-ea580c?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2 + Rust" />
  <img src="https://img.shields.io/badge/Installer-~13%20MB-10b981?style=flat-square" alt="Lightweight ~13 MB" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-6366f1?style=flat-square" alt="Apache-2.0 License" /></a>
</p>

<p>
  <a href="#-下载与安装">下载安装</a> &nbsp;&bull;&nbsp;
  <a href="#-核心特性">核心特性</a> &nbsp;&bull;&nbsp;
  <a href="#-支持的-ai-底座">支持底座</a> &nbsp;&bull;&nbsp;
  <a href="#-开发者指南">从源码启动</a>
</p>

<br />

<img src=".github/assets/preview-hero.webp" alt="One 多智能体群聊与隔离沙箱工作台预览" width="100%" />
<p><sub>多智能体群聊自动接力 &nbsp;&bull;&nbsp; 隔离沙箱协作工作台（自动轮播预览）</sub></p>

</div>

---

**One** 是一款轻量、本地优先（Local-First）的跨平台多智能体桌面协作与执行工作台。无需重复付费订阅，也不用把本地资料上传到第三方云端——直接把你本机已有的 **Claude Code、Codex、Qoder CLI、Antigravity、DeepSeek、通用 ACP、Ollama** 放进同一个群聊、文档空间与隔离工作台里协同工作。

无论是**深度调研、方案策划、文档与内容创作、资料整理与数据分析**，还是**工程开发与交叉审查**，你都可以按任务自由组建不同角色的智能体团队，让它们在群里讨论分工、在安全沙箱中落地产出，再由你把关交付。

> **为什么需要 One？**
>
> | 传统多窗口使用方式 | 使用 One |
> |---|---|
> | 在多个窗口间反复复制粘贴背景、方案与修改意见 | **群聊自动接力**：按需拉起调研、策划、执行、审查等任意角色，在一个群里自动接力闭环 |
> | 担心 Agent 直接改乱本机文件或项目目录 | **隔离沙箱工作台**：支持只读调研汇总、通用文件沙箱与 Git Worktree 隔离，审阅预览后再确认落盘 |
> | 结论散落在各对话里，换个会话又要从头交代 | **项目空间文档**：讨论成果一键沉淀为文档，支持所见即所得编辑与跨群 `@` 引用查阅 |
> | 底层 CLI 权限确认卡死或不可见 | **审批原样透传**：命令执行、文件修改与交互问答弹窗直接透传到界面，按需放行或本轮会话授权 |

---

## ✨ 核心特性

- **💬 自定义多角色群聊与独立上下文**
  同一个 AI 底座可自由创建任意职责与性格的角色（如调研分析、方案规划、内容创作、产品设计、工程实现、质量审查或日常伴聊助手）；每个群聊拥有完全独立的会话上下文互不串台，支持 `@` 精准点名、自动接力、一键暂停、复制回复以及本机历史会话克隆导入。
- **🛠️ 全场景隔离执行工作台（Workbench）**
  覆盖**只读并发调研与评审**、**通用文档/素材隔离文件沙箱**以及**代码仓库 Git Worktree 隔离**三种模式；全程实时展示思考过程、执行步骤与文件产物，完成后可自动流转审查把关并在原沙箱返工，最终由你逐文件预览 / 对比改动后一键交付。
- **📚 项目空间与个人备忘录**
  按项目组织多级文档与文件夹，内置所见即所得块编辑器、大纲导航与本地文件侧栏预览，不同群里的智能体可直接按需查阅最新文档；同时内置置顶「我的备忘录」，随时记录灵感、截图与文件，需要时 `@` 助手协作。
- **🔌 直接复用本机 AI 工具，零锁定**
  不绑定任何特定模型厂商，开箱支持主流 AI CLI 与本地模型；提供一键探测、托管安装、终端登录引导与连通测试。
- **⚡ ~13 MB 极速原生 · 100% 本地隐私**
  基于 **Tauri 2 + Rust** 原生构建（零 Electron 内存膨胀）；全部聊天、文档、本地目录与凭证仅存本机 SQLite，内置中英文热切换、存储空间安全清理与三平台签名自动更新。

---

## 📦 下载与安装

前往 [GitHub Releases](https://github.com/robt-alt/one/releases/latest) 页面下载对应平台安装包：

| 平台 | 推荐下载 | 备注 |
|---|---|---|
| **macOS（Apple Silicon · M1–M4）** | `One-macOS-arm64.dmg` | 拖入「应用程序」打开，支持应用内自动更新 |
| **macOS（Intel）** | `One-macOS-x64.dmg` | 拖入「应用程序」打开，支持应用内自动更新 |
| **Windows（x64）** | `One-Windows-x64-setup.exe` | 推荐 NSIS 版（免管理员权限，支持自动更新）；另附 `.msi` |
| **Linux（x64）** | `One-Linux-x64.AppImage` | 推荐 AppImage（支持自动更新）；另附 `.deb` |

### 3 步快速上手

1. **首次引导**：打开 One 后，按向导选择本机内置轻量小模型、本机 Ollama，或直接用已安装的 CLI 担任群管理员。
2. **连接本机底座**：在左下角「设置 → 本机底座运行状态」查看已就绪的 CLI，未安装或未登录的底座可按提示一键安装/登录。
3. **建群协作与审批交付**：在「消息」按场景拉群讨论或并发调研，需要产出文件或修改目录内容时批准启动工单，在「工作台」实时查看过程与产物预览，确认无误后一键交付。

---

## 🧩 支持的 AI 底座

| 底座 | 接入协议 / 方式 | 亮点 |
|---|---|---|
| **Claude Code** | 双向控制流协议 | 实时流式输出、思考过程、命令/文件审批与问答透传 |
| **OpenAI Codex** | Codex App Server | 原生事件流、推理轨迹、权限审批与 MCP 表单交互 |
| **Qoder CLI** | ACP (JSON-RPC stdio) | 流式工具轨迹、只读审查与交互权限映射 |
| **Google Antigravity (Agy)** | ACP (JSON-RPC stdio) | 自动发现可用模型、原生会话续接与审批透传 |
| **DeepSeek (`dsh`)** | ACP (JSON-RPC stdio) | DeepSeek Harness CLI 原生接入 |
| **通用 ACP (Universal)** | ACP (JSON-RPC stdio) | 自由接入任意兼容 ACP 协议的自定义 CLI |
| **Ollama** | 本机 HTTP API | 离线运行本地开源模型，隐私零外发 |
| **One 内置小模型** | 托管 `llama-server` | 自动探测宿主硬件（Metal / Vulkan / CPU），按需一键下载 |

---

## 🔒 隐私与本地数据

One 默认将所有本地数据存储在系统标准应用目录中，**不会向任何外部服务器上传你的文件、对话或凭证**：

- **macOS**：`~/Library/Application Support/com.one.desktop/`
- **Windows**：`%APPDATA%\com.one.desktop\`
- **Linux**：`~/.local/share/com.one.desktop/`

---

## 🛠️ 开发者指南

<details>
<summary><b>展开查看：从源码本地开发启动</b></summary>

### 环境要求

- **Node.js 22+**、**Rust Stable（`cargo`）**
- **Linux** 需额外安装：`libwebkit2gtk-4.1-dev`、`libayatana-appindicator3-dev`、`librsvg2-dev`、`patchelf`

### 本地开发

```bash
npm install
npm run tauri dev
```

> 国内网络首次拉取 Rust 依赖如遇 `index.crates.io` 连接超时，可在 `~/.cargo/config.toml` 配置国内 Cargo 镜像源后再运行。

</details>

---

## 📄 开源协议

本项目基于 [Apache License 2.0](./LICENSE) 开源。
