# Security Policy / 安全策略

<p>
  <a href="#简体中文"><b>简体中文</b></a> &nbsp;|&nbsp; <a href="#english"><b>English</b></a>
</p>

---

## 简体中文

### 支持维护的版本

以下版本会持续接收安全修复更新：

| 版本 | 是否支持安全更新 |
|---|---|
| `0.1.x`（当前最新） | ✅ 支持 |

### 如何上报安全漏洞

**请不要通过公开的 GitHub Issue 披露安全漏洞。**

如果你发现了安全问题，请通过 GitHub 的私密漏洞上报通道提交：

- 前往仓库 **[Security Advisories → Report a vulnerability](https://github.com/robt-alt/one/security/advisories/new)** 私密提交报告。

为了便于我们快速定位与修复，建议在报告中提供：

1. 受影响的 **One 版本号** 与 **操作系统平台**；
2. 清晰的复现步骤或最小 PoC；
3. 潜在影响范围（以及可能的修复建议，可选）。

我们通常会在 **72 小时内** 确认收到报告，并在验证修复后与你同步披露时间。

### 安全边界说明

One 采用 **100% 本地优先（Local-First）** 架构：全部聊天记录、项目文档、本地模型与配置均保存在用户本机应用数据目录，不会上传至任何 One 远端服务器。以下类别属于重点关注的安全范围：

- 工作台文件沙箱 / Git Worktree 隔离逃逸或未授权越界写入；
- 底层 AI CLI 权限审批绕过（未经用户确认直接放行危险命令或文件修改）；
- Tauri IPC / 本地文件预览协议的路径穿越问题；
- 应用内自动更新签名校验（ed25519）与安装包完整性问题。

---

## English

### Supported Versions

Security fixes are actively provided for the following releases:

| Version | Supported |
|---|---|
| `0.1.x` (latest) | ✅ Yes |

### Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub Issues.**

Instead, please submit a private report via GitHub Security Advisories:

- Open **[Security Advisories → Report a vulnerability](https://github.com/robt-alt/one/security/advisories/new)**.

Please include as much helpful detail as possible:

1. Affected **One version** and **operating system / architecture**;
2. Clear reproduction steps or a minimal proof of concept;
3. Potential impact (and any suggested mitigation, if applicable).

We aim to acknowledge reports within **72 hours** and coordinate disclosure once a fix is ready.

### Scope & Security Model

One is strictly **local-first**: all conversations, project documents, local models, and settings reside on the user's machine and are never sent to any One backend server. High-priority security areas include:

- Isolation escapes or unauthorized out-of-scope writes from the Workbench file sandbox or Git Worktree;
- Bypasses of the interactive permission / command-approval pass-through for underlying AI CLIs;
- Path traversal in Tauri IPC commands or local asset preview handling;
- Issues affecting signed in-app updater verification (`ed25519`) or release artifact integrity.
