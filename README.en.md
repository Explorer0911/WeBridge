<div align="center">

<img src="./assets/icons/webridge.png" alt="WeBridge Icon" width="96" />

# WeBridge

**A three-channel bridging and approval console for local development workspaces (`1.0.1`)**

**English (Current)** | [简体中文](./README.md)

</div>

Built on Tauri (Rust + TypeScript/Vite), connecting local bridge channels for **Gemini Web**, **Google Studio**, and **Deepseek Web**, with permission guards, file and command approval with one-click undo, light canvas surface layering themes, and portable build support.

![WeBridge Console UI](./assets/WeBridgeUI.png)

---

## Key Features

* **Three-Channel & Workspace Management**
  * Switch between **Gemini Web**, **Google Studio**, and **Deepseek Web** channels and inspect live status across web bridging and local loopback modes
  * Switch workspace folders, maintain recent folder history, and toggle folder auto-memory, with per-channel state isolation and cleanup of stale pending approvals or change history on workspace switch
  * Configure permission levels, shell execution, shell auto-approval, and launch auto-start per channel
* **Approvals, Change Undo & Live Activity Feed**
  * Require local approval for sensitive file reads, edits, and command execution, with single-item review, batch review, and one-click undo from recent file changes
  * Inspect real-time activity logs and diagnostics covering session creation, tool calls, review outcomes, and error events
* **Light Surface Layering Themes**
  * Uses subtle light canvas and surface layering in Settings, supporting live switching and persistence across **Default Light Gray**, **Crystal**, and **Alabaster**
  * Keeps cards high-contrast, status indicators clear, and compact window layouts readable for everyday desktop use

---

## Quick Start

### 1. Run the Portable Executable

If you already have or built the portable executable at `..\Portable\WeBridge.exe` (`D:\CodexPlayground\WeBridge\Portable\WeBridge.exe`):

```cmd
start "" "..\Portable\WeBridge.exe"
```

Use the top **Setup Wizard** on first run to configure your workspace folder and channel settings, then adjust permission modes and light surface themes in **Settings**.

### 2. Local Development

From `D:\CodexPlayground\WeBridge\WeBridge-main`, run the development launcher:

```cmd
.\start-webridge.cmd
```

The script checks the launch environment, prepares or reuses bundled runtime assets, and starts the Vite frontend together with the Tauri backend.

### 3. One-Click Portable Build

From `D:\CodexPlayground\WeBridge\WeBridge-main`, run the one-click build script to execute tests, build the frontend, and produce the unified Rust release executable:

```cmd
.\一键构建.bat
```

The portable binary is output to `..\Portable\WeBridge.exe`.

---

## Tips & Troubleshooting

* **Permission & Approval Pacing**: Start with a conservative permission mode when testing new workflows, then switch to auto-read or direct read-write once tool behavior and target paths match expectations; watch workspace boundaries when enabling shell commands or auto-approval.
* **Port & Host Header Checks**: If a web bridge or local loopback channel cannot be reached, verify the active listening port, request `Host` header, and local loopback connectivity, then cross-check the **Diagnostics** modal and live activity feed.
* **Console Output & Build Artifacts**: If interactive prompts and log lines interleave near the end of the Windows batch build, check `..\Portable\WeBridge.exe` existence and timestamp first, then verify with test and preflight commands.

---

## Repository Layout

* `src/`: React + TypeScript console UI, settings and diagnostics modals, setup wizard, and light theme styles (`src/styles.css`)
* `src-tauri/`: Tauri shell and Rust core logic, including the `web_bridge` gateway, sessions and auth, approvals and undo, command execution, and config/state management
* `scripts/`: Version checks, pre-release checks, resource preparation, and portable build scripts
* `runtime/`: Bundled runtime resources and helper tools (`coding-tools-mcp` bundled at `0.2.2`)

---

## Documentation & Notices

* Changelog: see [CHANGELOG.md](./CHANGELOG.md)
* Contributing: see [CONTRIBUTING.md](./CONTRIBUTING.md)
* Security: see [SECURITY.md](./SECURITY.md)
* Bridge & Architecture Details: see [WEBRIDGE.md](./WEBRIDGE.md)
* Third-Party Notices: see [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)
* License: see [LICENSE](./LICENSE)

This project is an independent local bridge and console utility and is not affiliated with, endorsed by, or sponsored by any third-party web service or platform. Usage and distribution are subject to applicable third-party terms and this repository's license.
