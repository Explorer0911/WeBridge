<div align="center">

<img src="./assets/icons/webridge.png" alt="WeBridge Icon" width="96" />

# WeBridge

**面向本地开发工作区的三通道桥接与审批控制台（版本 `1.0.1`）**

[English](./README.en.md) | **简体中文（当前）**

</div>

基于 Tauri（Rust + TypeScript/Vite）构建，打通 **Gemini Web**、**Google Studio** 与 **Deepseek Web** 本地桥接通道，提供权限守卫、文件/命令审批与一键撤销、浅色画布分层主题以及便携版构建支持。

![WeBridge 控制台界面](./assets/WeBridgeUI.png)

---

## 核心特性

* **三通道与工作目录管理**
  * 支持 **Gemini Web**、**Google Studio** 与 **Deepseek Web** 通道切换与状态观测，兼顾 Web 桥接与本机直连场景
  * 支持工作目录切换、最近目录记录与目录自动记忆，工作区切换时可按通道状态隔离与清理旧待审/变更记录
  * 提供权限模式切换、命令行开关、命令行免审批与启动自动运行控制
* **审批流、变更撤销与实时流水**
  * 敏感文件读写、变更与命令执行支持本地审批，提供单条审批、批量审批与变更历史一键撤销
  * 内置实时活动流水与状态诊断，便于查看会话建立、工具调用、审批结果与异常日志
* **浅色画布分层主题**
  * 采用轻透浅色画布与栏位分层设计，在「设置」中支持 **默认浅灰**、**清透岩蓝** 与 **暖雪石膏** 实时切换并持久化保存
  * 保持高对比度卡片、清晰状态指示点与紧凑窗口排版，适配日常桌面控制台操作

---

## 快速开始

### 1. 运行便携版

若已完成构建或获取便携包，可直接运行 `..\Portable\WeBridge.exe`（位于 `D:\CodexPlayground\WeBridge\Portable\WeBridge.exe`）：

```cmd
start "" "..\Portable\WeBridge.exe"
```

首次使用可通过顶部「接入向导」完成工作目录与通道基础配置，随后在「设置」中按需调整权限模式与浅色画布分层。

### 2. 本地开发启动

在项目根目录 `D:\CodexPlayground\WeBridge\WeBridge-main` 下运行开发启动脚本：

```cmd
.\start-webridge.cmd
```

脚本会检查启动环境、复用或准备运行时资源，并拉起 Vite 前端与 Tauri 后端开发进程。

### 3. 一键构建便携版

在 `D:\CodexPlayground\WeBridge\WeBridge-main` 下执行一键构建脚本，完成测试、前端构建与统一 Rust 释放版打包：

```cmd
.\一键构建.bat
```

构建完成后将在上级目录生成 `..\Portable\WeBridge.exe`。

---

## 使用提示与常见排查

* **权限与审批节奏**：日常调试建议先从审慎权限开始，确认工具调用与文件路径符合预期后再按需放开自动读或直接读写；启用命令行或免审批时请留意工作目录与执行边界。
* **端口与主机头检查**：若本地桥接或本机直连无法访问，先核对通道监听端口状态、请求 `Host` 与本地环回连通性，再结合「诊断」弹窗与实时流水定位原因。
* **终端输出与构建产物**：Windows 批处理构建收尾阶段若出现交互提示与日志行交错显示，可先检查 `..\Portable\WeBridge.exe` 是否已生成及文件时间戳，再结合测试与校验命令复核。

---

## 目录与模块导览

* `src/`：React + TypeScript 控制台界面、设置与诊断弹窗、接入向导及浅色主题样式（`src/styles.css`）
* `src-tauri/`：Tauri 应用壳层与 Rust 核心逻辑，包含 `web_bridge` 网关、会话与鉴权、审批与撤销、命令执行及配置状态管理
* `scripts/`：版本校验、发布预检、运行时准备与便携包构建脚本
* `runtime/`：随包运行时资源与工具组件（随包 `coding-tools-mcp` 版本为 `0.2.2`）

---

## 专项文档与开源说明

* 变更记录：见 [CHANGELOG.md](./CHANGELOG.md)
* 贡献规范：见 [CONTRIBUTING.md](./CONTRIBUTING.md)
* 安全说明：见 [SECURITY.md](./SECURITY.md)
* 桥接与架构细节：见 [WEBRIDGE.md](./WEBRIDGE.md)
* 第三方组件声明：见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)
* 开源协议：见 [LICENSE](./LICENSE)

本工具为独立本地桥接与控制台项目，与所接入的第三方网页服务及平台无官方隶属或担保关系；使用与分发请遵守对应平台服务条款及本仓库开源协议。
