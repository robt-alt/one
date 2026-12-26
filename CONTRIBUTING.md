# Contributing to One / 参与贡献

<p>
  <a href="#简体中文"><b>简体中文</b></a> &nbsp;|&nbsp; <a href="#english"><b>English</b></a>
</p>

---

## 简体中文

感谢你关注并愿意参与 **One** 的共建！无论是反馈 Bug、提出功能建议、完善中英文文案，还是直接提交代码 PR，都非常欢迎。

### 参与方式

- **反馈问题（Bug Report）**：提交 [Issue](https://github.com/robt-alt/one/issues) 时，请尽量附上操作系统与芯片架构（如 macOS arm64 / Windows x64 / Linux x64）、One 版本号、涉及的 AI 底座（如 Claude Code / Codex / Qoder CLI / Agy / Ollama）以及复现步骤或截图。
- **功能建议（Feature Request）**：欢迎在 Issue 中描述具体使用场景、当前痛点以及期望的交互方式。
- **提交代码（Pull Request）**：对于较大改动，建议先开 Issue 对齐设计方向，再提交 PR，避免重复劳动。

### 本地开发环境

1. **环境要求**：
   - **Node.js 22+**
   - **Rust Stable（`cargo`）**
   - **Linux** 需额外安装：`libwebkit2gtk-4.1-dev`、`libayatana-appindicator3-dev`、`librsvg2-dev`、`patchelf`
2. **Fork 并克隆仓库**：
   ```bash
   git clone https://github.com/<your-username>/one.git
   cd one
   npm install
   npm run tauri dev
   ```
3. **基于 `main` 创建特性分支**：
   ```bash
   git checkout -b feat/your-feature-name
   ```

### 提交前检查与规范

提交 PR 前，请确认本地通过以下校验：

```bash
# 前端类型检查与构建
npx tsc --noEmit && npm run build

# Rust 后端单测与集成测试
cargo test --manifest-path src-tauri/Cargo.toml
```

请同时遵循以下基本约定：

- **单一职责（SRP）**：保持每个模块、组件和后端服务职责清晰内聚，将通用 UI 与工具逻辑沉淀到共享层复用，避免把多个无关职责揉进同一个文件。
- **测试与正式代码物理分离**：严禁将单元测试体（如 Rust 的 `#[cfg(test)] mod tests { ... }` 或测试夹具）直接内联写在正式生产代码文件中；Rust 单元测试统一放在同级独立 `*_tests.rs` 文件中（正式文件末尾仅保留 `#[cfg(test)] #[path = "..._tests.rs"] mod tests;` 挂载声明），前端测试统一使用独立 `*.test.ts` / `*.test.tsx` 文件。
- **中英文国际化一致**：所有新增或修改的界面文案请同步维护 `zh-CN` 与 `en-US` 两套词条，不要在组件中硬编码面向用户的展示文本。
- **保持本地隐私与干净提交**：请勿提交本机绝对路径、个人密钥/证书、测试数据库或无关的格式化噪音；每个 PR 尽量聚焦一个明确主题。
- **提交信息建议**：推荐采用 Conventional Commits 风格（如 `feat:`、`fix:`、`docs:`、`refactor:`、`chore:`）。

### 开源协议说明

向本项目提交的所有贡献（Contribution），均视为同意依据仓库根目录的 [Apache License 2.0](./LICENSE) 协议进行许可。

---

## English

Thank you for your interest in contributing to **One**! Bug reports, feature ideas, localization improvements, documentation updates, and pull requests are all welcome.

### Ways to Contribute

- **Bug Reports**: When opening an [Issue](https://github.com/robt-alt/one/issues), please include your OS and architecture (e.g. macOS arm64 / Windows x64 / Linux x64), One version, the AI CLI/engine involved (e.g. Claude Code, Codex, Qoder CLI, Agy, Ollama), and clear reproduction steps.
- **Feature Requests**: Describe the workflow, pain point, and expected behavior before jumping into large changes.
- **Pull Requests**: For significant architectural or UX changes, please open an Issue first to align on direction.

### Local Development Setup

1. **Prerequisites**:
   - **Node.js 22+**
   - **Rust Stable (`cargo`)**
   - **Linux** system packages: `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`
2. **Fork, clone, and run**:
   ```bash
   git clone https://github.com/<your-username>/one.git
   cd one
   npm install
   npm run tauri dev
   ```
3. **Create a branch from `main`**:
   ```bash
   git checkout -b feat/your-feature-name
   ```

### Pull Request Checklist & Guidelines

Before opening a PR, please make sure all local checks pass:

```bash
# Frontend typecheck & production build
npx tsc --noEmit && npm run build

# Rust unit & integration tests
cargo test --manifest-path src-tauri/Cargo.toml
```

Please keep these guidelines in mind:

- **Single Responsibility (SRP)**: Keep modules, UI components, and backend services focused on one clear responsibility, reusing shared primitives instead of duplicating logic.
- **Separate Test & Production Files**: Never inline unit test bodies (such as Rust `#[cfg(test)] mod tests { ... }` blocks or test fixtures) inside production source files. Place Rust unit tests in sibling `*_tests.rs` files (keeping only `#[cfg(test)] #[path = "..._tests.rs"] mod tests;` in the source file), and use standalone `*.test.ts` / `*.test.tsx` files for frontend tests.
- **Bilingual i18n Parity**: Keep `zh-CN` and `en-US` locale strings completely in sync—avoid hardcoded user-facing copy in UI components.
- **Privacy & Clean Diffs**: Never commit local absolute paths, private keys/certificates, database files, or unrelated formatting changes. Keep each PR focused on a single topic.
- **Commit Messages**: Conventional Commits (`feat:`, `fix:`, `docs:`, `refactor:`, `chore:`) are appreciated.

### License

By submitting a contribution to this repository, you agree that your contribution is licensed under the [Apache License 2.0](./LICENSE).
