<div align="center">

<img src="./assets/icons/webridge.png" alt="WeBridge" width="96" />

# WeBridge

**让网页 AI 连接你的本地工作空间**

v2.0.1 · Windows x64 · MCP · AI 辅助开发 · 便携运行

[English](./README.en.md) | 简体中文 | [高级使用指南](./WEBRIDGE.md)

</div>

WeBridge 是一款 Windows 本地工作区桥接工具，通过 MCP（Model Context Protocol）连接 Gemini Web、Google AI Studio、DeepSeek Web 和 ChatGPT。在授权范围内，AI 可以直接读取项目文件、搜索代码、修改程序、执行命令、运行测试和处理工程任务，不必反复上传文件、复制代码或手动转交命令输出。

四个通道可独立配置、同时运行，提供工作目录管理、权限控制、操作审批、文件变更撤销、实时活动记录与连接诊断。WeBridge 不提供 AI 模型，不替代平台订阅或使用额度；模型推理仍由各平台完成。

![WeBridge 控制台](./assets/WeBridgeUI.png)

## 目录

- [支持的平台与连接架构](#支持的平台与连接架构)
- [下载与快速开始](#下载与快速开始)
- [Gemini Web 接入](#gemini-web-接入)
- [Google AI Studio 接入](#google-ai-studio-接入)
- [DeepSeek Web 接入](#deepseek-web-接入)
- [ChatGPT 接入](#chatgpt-接入)
- [连接测试](#连接测试)
- [日常使用与权限](#日常使用与权限)
- [进阶功能](#进阶功能)
- [常见问题](#常见问题)
- [开发与构建](#开发与构建)

## 支持的平台与连接架构

| 平台 | 连接方式 | 使用前提 |
| --- | --- | --- |
| <img src="./assets/icons/gemini-web.png" width="22" alt="" /> [Gemini Web](https://gemini.google.com/) | Tailscale Funnel + OAuth | Gemini 自定义关联应用权限、Tailscale 账号 |
| <img src="./assets/icons/ai-studio.png" width="22" alt="" /> [Google AI Studio](https://aistudio.google.com/) | 浏览器 MCP 扩展 + 本机 HTTP | 兼容的浏览器扩展 |
| <img src="./assets/icons/deepseek.svg" width="22" alt="" /> [DeepSeek Web](https://chat.deepseek.com/) | 浏览器 MCP 扩展 + 本机 HTTP | 支持 DeepSeek 的浏览器扩展 |
| <img src="./assets/icons/chatgpt.svg" width="22" alt="" /> [ChatGPT](https://chatgpt.com/) | OpenAI Secure MCP Tunnel | 支持 Tunnel、自定义插件的账号与工作区 |

只需配置你希望使用的平台。Gemini Web 与 ChatGPT 使用平台自定义应用接入；AI Studio 与 DeepSeek 通过扩展转接工具调用，不需要公网隧道。

```mermaid
flowchart TB
    G["Gemini Web"] <-->|MCP + OAuth| T["Tailscale Funnel"]
    A["Google AI Studio"] <-->|工具调用与结果| X["浏览器 MCP 扩展"]
    D["DeepSeek Web"] <-->|工具调用与结果| Y["浏览器 MCP 扩展"]
    C["ChatGPT"] <-->|自定义插件| O["OpenAI Secure MCP Tunnel"]
    subgraph PC["Windows 本机 · WeBridge"]
      WG["Gemini Web 通道"]
      WA["Google Studio 通道<br/>127.0.0.1:38450"]
      WD["DeepSeek Web 通道<br/>127.0.0.1:38451"]
      WC["GPT Chat 通道<br/>127.0.0.1:38452"]
      P["各通道独立工作目录、权限、审批与记录"]
      F["文件读取 / 搜索 / 编辑"]
      S["PowerShell / 预设命令 / 工程任务"]
      WG & WA & WD & WC <--> P
      P <--> F & S
    end
    T <--> WG
    X <--> WA
    Y <--> WD
    O <--> WC
```

上图中的端口为默认值；修改端口后以软件显示的地址为准。Gemini Web 使用公网 HTTPS 地址，另外三个本地监听地址不应暴露到公网。

## 下载与快速开始

### 1. 下载并运行

从本仓库的 [Releases 页面](../../releases) 下载 Windows x64 便携版发行文件 **WeBridge.exe**（以实际发行附件为准），双击启动。也可下载 `WeBridge_2.0.1_x64-setup.exe` 安装版（安装需要管理员权限）；发行附件 `SHA256SUMS.txt` 提供校验值。本版二进制未签名。

普通用户不需要安装 Rust、Node.js、Python、Go，也无需自行构建或手动启动 Tunnel 客户端。程序需要 Windows 可用的 WebView2 运行环境；如果系统缺少该组件，可参阅 [Microsoft WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) 安装说明。

### 2. 选择平台和项目

在软件顶部点击「接入向导」，选择需要接入的 AI 平台；也可以在主界面切换对应页签。选择希望 AI 访问的项目文件夹，例如：

```text
D:\Projects\MyProject
```

首次测试建议创建一个独立的测试文件夹，在其中放置一个普通 UTF-8 文本文件（如 `hello.txt`，内容为 `Hello WeBridge`），避免直接授权重要项目或整个磁盘。

### 3. 设置权限

| 模式 | 读取授权文件 | 创建、修改文件 |
| --- | --- | --- |
| 只读 | 自动读取 | 禁止 |
| 读写审批（全审批） | 需要审批 | 需要审批 |
| 仅写审批（自动读 · 写审批） | 自动读取 | 需要审批 |
| 直接读写 | 自动读取 | 在允许范围内直接执行 |

首次接入建议选择「只读」或「仅写审批」，保持命令行关闭。若需要目录测试，确认「允许列出文件名」已开启。不同通道分别保存权限与工作目录。

### 4. 完成接入

```mermaid
flowchart TD
    A["下载并运行 WeBridge.exe"] --> B["打开接入向导"]
    B --> C{"选择平台"}
    C --> G["Gemini Web"]
    C --> E["AI Studio / DeepSeek"]
    C --> T["GPT Chat"]
    G --> G1["选择目录与权限<br/>登录 Tailscale / 添加关联应用"]
    E --> E1["选择目录与权限<br/>安装扩展 / 配置 HTTP 地址"]
    T --> T1["保存 Tunnel 凭据<br/>选择目录 / 创建插件"]
    G1 & E1 & T1 --> V["调用只读工具验证"]
    V --> Q{"返回真实文件内容？"}
    Q -->|是| R["开始使用"]
    Q -->|否| D["查看诊断与活动流水"]
```

按下方对应平台的教程配置即可。软件向导中的就绪状态用于检查连接准备情况，实际工具调用成功才代表接入完成。

## Gemini Web 接入

Gemini Web 通过 Gemini 自定义关联应用访问 WeBridge 的公网 MCP 服务。此方式不需要浏览器 MCP 扩展。

### 1. 准备账号

- 在 [Gemini 网页版](https://gemini.google.com/) 确认账号支持自定义关联应用（参阅 [Google 官方资格及配置说明](https://support.google.com/gemini/answer/17209137?hl=en)）。
- 注册或登录 [Tailscale](https://tailscale.com/)。WeBridge 已内置 Tailscale Funnel 客户端，使用内置模式时无需另外安装系统 Tailscale。

### 2. 启动公网桥接

1. 打开 WeBridge「接入向导」，选择 Gemini Web。
2. 选择工作目录、设置权限，点击「启动并连接」。
3. 首次使用点击「打开浏览器登录 Tailscale」，完成账号登录与节点授权。
4. 返回 WeBridge，等待界面显示实际公网 MCP 地址，点击复制。

地址示例（不可直接使用）：

```text
https://webridge.example.ts.net/mcp
```

如登录成功但未生成地址，在 [Tailscale 管理控制台](https://login.tailscale.com/admin) 检查 MagicDNS、HTTPS 及节点的 Funnel 策略权限。需要沿用已有系统 Tailscale 节点时，可在 WeBridge 设置选择系统模式。详见 [Funnel 官方文档](https://tailscale.com/kb/1223/funnel)。

### 3. 在 Gemini 中添加应用

在接入向导点击「打开 Gemini 关联应用设置」，或从 Gemini 设置进入关联应用（Connected Apps），选择添加自定义应用，填写刚复制的 MCP 地址。

| 参数 | 内容 |
| --- | --- |
| MCP Server URL | WeBridge 当前显示的公网 HTTPS 地址 |
| 名称（如要求） | WeBridge |
| 认证 | OAuth 2.1；优先使用默认自动注册流程 |
| Client ID / Secret | 一般无需手动设置 |

若 Gemini 明确要求手动 OAuth 凭据，在 WeBridge 向导展开「可选参数与静态 OAuth 凭据」，填入 Gemini 实际提供的回调地址，点击「生成凭据」，再将生成的 Client ID 与 Secret 填回 Gemini。不要使用示例或其他应用的回调地址。

### 4. 授权与使用

Gemini 发起连接后，在 WeBridge 桌面端核对应用及授权码并批准。返回 Gemini，选择该关联应用并发送[连接测试](#连接测试)中的指令。

```mermaid
sequenceDiagram
    actor U as 用户
    participant W as WeBridge
    participant T as Tailscale Funnel
    participant G as Gemini
    U->>W: 选择目录、启动桥接
    W->>T: 登录并启用 Funnel
    T-->>W: 公网 HTTPS 地址
    U->>G: 添加 MCP 地址
    G->>W: 经 Funnel 发起 OAuth 授权
    W->>U: 显示待审批授权
    U->>W: 核对并批准
    W-->>G: 完成授权
    G->>W: MCP 工具调用
    W-->>G: 返回授权范围内的结果
```

已有连接失效时，优先在 Gemini 对现有应用重新连接或重新授权，再在桌面端确认，无需删除重建。只有实际调用成功才表示配置完成。

## Google AI Studio 接入

WeBridge 界面中的「Google Studio」对应 [Google AI Studio](https://aistudio.google.com/)。该通道通过浏览器 MCP 扩展访问本机服务，不需要 Tailscale 或 OpenAI Tunnel。

### 1. 安装浏览器扩展

推荐从以下独立第三方项目获取扩展：

| 扩展 | 下载入口 | 适用说明 |
| --- | --- | --- |
| MCP SuperAssistant | [Chrome 网上应用店](https://chromewebstore.google.com/detail/mcp-superassistant/kngiafgkdnlkgmefdafaibkibegkcaef) · [GitHub](https://github.com/srbhptl39/MCP-SuperAssistant) | 支持 AI Studio、DeepSeek 等多个平台 |
| MCP SuperAssistant-G | [GitHub](https://github.com/andrewngcanton-gif/MCP-SuperAssistant-G) · [Releases](https://github.com/andrewngcanton-gif/MCP-SuperAssistant-G/releases) | 可选的 Gemini / AI Studio 改进版；实际兼容性取决于扩展版本 |

优先使用商店安装版，也可以按扩展项目说明手动安装已构建的扩展：

1. 下载扩展发行 ZIP（不是 GitHub 自动生成的源码 ZIP），解压到固定目录。
2. Chrome 打开 `chrome://extensions/`，Edge 打开 `edge://extensions/`。
3. 开启「开发者模式」，点击「加载已解压的扩展程序」。
4. 选择包含 `manifest.json` 的扩展目录。
5. 确认扩展已启用，按需允许其访问 AI Studio 网页，打开或刷新网页。

```mermaid
flowchart LR
    A["商店安装"] --> E["启用扩展"]
    B["发行 ZIP"] --> C["解压<br/>manifest.json"]
    C --> D["开发者模式<br/>加载已解压扩展"]
    D --> E
    E --> F["刷新 AI Studio"]
    F --> G["打开 MCP 扩展侧栏"]
```

只从可信项目或商店下载，不要同时启用多个会注入同一网页的 MCP 扩展。扩展的界面、按钮名称及支持站点会随版本变化，具体以其文档为准。

### 2. 在 WeBridge 中启动服务

进入「Google Studio」页签，选择项目文件夹与权限，点击「启动桥接」；在接入向导中的对应按钮为「启动本机直连」。

默认监听地址：

```text
http://127.0.0.1:38450/mcp
```

点击「复制扩展连接地址」。复制的是含访问口令的完整地址，而不是上述普通监听地址。

### 3. 配置 MCP 扩展

打开 AI Studio 页面的 MCP SuperAssistant 侧栏，进入服务器连接配置，添加或编辑连接。

| 扩展配置 | 填写内容 |
| --- | --- |
| 协议 / Connection Type | Streamable HTTP |
| Server URI / URL | 粘贴 WeBridge 复制的完整扩展连接地址 |
| 认证请求头 | 使用完整认证地址时无需另填 |

支持自定义请求头的扩展也可使用普通 MCP URL，并添加 `Authorization: Bearer <访问口令>`，口令从 WeBridge「诊断」或向导复制。两种配置任选其一。

WeBridge 已直接提供 Streamable HTTP 服务，不需要另行运行 SuperAssistant Proxy、npx 或本地 MCP 代理。

```mermaid
flowchart TD
    A["WeBridge：复制扩展连接地址"] --> B["扩展连接设置"]
    B --> C["Streamable HTTP"]
    C --> D["粘贴完整认证 URL<br/>127.0.0.1:38450/mcp/口令"]
    D --> E["保存并连接"]
    E --> F{"工具列表可用？"}
    F -->|是| G["启用工具 / 配置 System Instructions"]
    F -->|否| H["检查端口、口令和扩展 Origin"]
    G --> I["发送只读测试指令"]
```

### 4. 处理扩展来源校验

如果软件显示扩展来源被拦截，先在浏览器扩展管理页核对扩展 ID。可在 WeBridge 向导填写该 ID，或在对应通道设置填写完整 Origin（例如 `chrome-extension://<32位扩展ID>`，末尾不加斜杠）。确认信任后重新连接；不要信任未知来源。

### 5. 启用工具并验证

在扩展的工具列表中确认已发现 WeBridge 工具，按扩展提示启用所需工具。若扩展需要复制生成的工具提示词（System Instructions），将其添加到 AI Studio 的系统指令区域；如果扩展能够自动注入，则使用其自动功能。然后选择模型，在新对话中执行[连接测试](#连接测试)。

## DeepSeek Web 接入

DeepSeek 复用上一节的扩展安装方式，但采用独立通道、端口和认证口令。建议使用明确支持 DeepSeek 的 MCP SuperAssistant 原版；其他改进版需先确认支持情况。

1. 打开 WeBridge「Deepseek Web」页签。
2. 选择项目文件夹和权限，点击「启动桥接」。
3. 点击「复制扩展连接地址」。
4. 打开 [DeepSeek 网页版](https://chat.deepseek.com/)，进入扩展侧栏。
5. 选择 Streamable HTTP，粘贴当前 DeepSeek 通道的完整认证地址并连接。
6. 启用相应工具和扩展提示词，发送[连接测试](#连接测试)指令。

| 通道参数 | 默认值 |
| --- | --- |
| 普通监听地址 | `http://127.0.0.1:38451/deepseek/mcp` |
| 认证地址形式 | `http://127.0.0.1:38451/deepseek/mcp/<访问口令>` |
| 协议 | Streamable HTTP |

不要使用 AI Studio 的地址或口令。如果同时连接两者，在各自网页选择对应服务器；检查工具调用记录确实出现在对应 WeBridge 通道。

## ChatGPT 接入

软件中的 GPT Chat 通道使用 OpenAI Secure MCP Tunnel，无需 Tailscale 或浏览器扩展。WeBridge 内置 Tunnel 客户端，负责将本地 MCP 服务通过出站连接接入 OpenAI。

### 1. 创建 OpenAI Tunnel

打开 WeBridge 的「GPT Chat 接入向导」，点击「打开 Tunnel ID 设置」，或直接打开 [OpenAI Tunnel 管理页面](https://platform.openai.com/settings/organization/tunnels)，登录并选择相应组织。

在 Tunnel 管理界面创建 Tunnel，确保关联到计划使用的 ChatGPT 工作区，而不只是 Platform 组织。复制创建后显示的 Tunnel ID。如果账号没有创建权限，请由组织管理员配置；创建者需要相应 Tunnels Read + Manage 权限，使用者需要 Read + Use 权限。

官方说明：[Secure MCP Tunnel](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels) · [客户端接入指南](https://github.com/openai/tunnel-client/blob/master/docs/end-user-guide.md)。

### 2. 创建 Runtime API Key

在向导中点击「打开 Runtime API Key 设置」，或打开 [OpenAI Runtime API keys](https://platform.openai.com/settings/organization/api-keys)，选择对应组织，创建适用于该 Tunnel 的密钥。选择 Restricted 类型，仅授予 Tunnels Read + Use；不要用 Admin API Key 代替运行时密钥。

| 参数 | 用途 | 填写位置 |
| --- | --- | --- |
| Tunnel ID | 标识已创建的 Tunnel | WeBridge、ChatGPT 插件 |
| Runtime API Key | 认证本机 Tunnel 客户端 | 仅 WeBridge 凭据设置 |

Runtime API Key 不应提交到 GitHub、填写到 AI 对话或出现在教程截图中。

### 3. 配置 WeBridge 并启动

在 GPT Chat 接入向导依次完成：

1. 输入 Tunnel ID 和 Runtime API Key，点击「保存凭据」。
2. 点击「选择项目文件夹」，设置权限（建议先用只读）。
3. 点击「启动桥接」，检查本机服务和 Tunnel 是否就绪。

密钥保存在 Windows 安全凭据中。无需手动安装 Tunnel 客户端或编辑客户端配置文件；默认本机监听地址为 `http://127.0.0.1:38452/mcp`，**不要将该地址填入 ChatGPT**。

### 4. 创建 ChatGPT 自定义插件

在向导点击「打开 ChatGPT 插件设置」，启用开发者模式（若账号及工作区支持），然后点击「打开新建插件页」。填写：

| 配置项 | 内容 |
| --- | --- |
| 名称 | WeBridge |
| 描述 | 本地工作区桥接工具 |
| 连接方式 | Tunnel |
| Tunnel ID | 与 WeBridge 保存的 ID 相同 |
| 认证方式 | 无认证（当前 WeBridge Tunnel 接入方式） |

这里的「无认证」是应用层设置，不代表 Tunnel 无访问控制；Tunnel 客户端仍通过 Runtime API Key 认证。

```mermaid
flowchart TB
    subgraph Cloud["OpenAI 平台"]
      P["Platform 组织<br/>创建 Tunnel 并关联工作区"]
      ID["Tunnel ID"]
      K["Runtime API Key<br/>Tunnels Read + Use"]
      C["ChatGPT 自定义插件<br/>连接方式：Tunnel"]
      T["Secure MCP Tunnel"]
      P --> ID & K
      ID --> C
      C <--> T
    end
    subgraph Local["Windows 本机"]
      W["WeBridge GPT Chat 向导<br/>保存 ID 与 Key"]
      B["内置 Tunnel 客户端"]
      M["本地 MCP 网关<br/>工作目录与权限"]
      W --> B
      B <--> M
    end
    ID & K --> W
    B <-->|出站安全连接| T
```

如果已经有相同 Tunnel ID 的插件，优先重新连接该插件并刷新工具列表。Tunnel 就绪仅表示客户端已连通；在新 ChatGPT 对话中选择插件并调用工具后，才算完成接入。

## 连接测试

先使用简单的只读任务。将下面的指令发送到已接入的 AI 对话：

```text
请调用 WeBridge 的工具，列出当前授权工作目录中的文件，
读取 hello.txt 并返回其内容。不要修改文件或执行命令。
```

若未创建 `hello.txt`，可替换成测试目录中已知的普通文本文件。对于 GPT Chat，还可使用：

```text
请调用 workspace_context 获取当前工作区状态，
再通过 filesystem 的 list 操作列出目录内容。
仅执行读取操作。
```

确认以下三项：AI 返回真实目录或文件内容；WeBridge 对应通道出现本次工具调用记录；操作符合设置的工作目录与权限。

```mermaid
flowchart LR
    A["本地监听"] --> B["传输 / 隧道"]
    B --> C["认证 / Origin"]
    C --> D["MCP 会话"]
    D --> E["工具发现"]
    E --> F["实际工具响应"]
```

连接排查应逐层进行。历史成功记录、监听端口就绪或隧道在线不等同于当前 AI 会话可调用工具。

## 日常使用与权限

| 操作 | 使用方法 |
| --- | --- |
| 项目切换 | 在对应通道选择新工作目录；旧通道任务及待审批项将被取消或清理 |
| 文件读取 | 直接告诉 AI 要阅读的文件、目录或代码问题 |
| 文件修改 | 在审批模式下查看差异并批准或拒绝；直接读写模式无需逐次审批 |
| 撤销 | 在变更历史中查看并撤销支持的文件修改；冲突时不会盲目覆盖 |
| 命令行 | 在设置启用命令行；默认需要审批，直接读写模式下才能配置免审批 |
| 活动记录 | 在对应通道查看请求、审批、工具响应与异常 |
| 自动连接 | 按需开启通道自动连接及软件系统自启动 |

```mermaid
flowchart TD
    A["AI 请求工具操作"] --> B{"工作区与权限检查"}
    B -->|拒绝| R["返回拒绝原因"]
    B -->|允许直接执行| E["执行操作"]
    B -->|需要审批| U{"用户核对并审批"}
    U -->|拒绝| R
    U -->|批准| E
    E --> L["返回结果 / 活动流水"]
    E -->|支持的文件变更| H["变更记录"]
    H --> J["用户选择撤销"]
    J --> K["冲突检查后恢复"]
```

可直接使用自然语言发起任务，例如：

| 场景 | 对话示例 |
| --- | --- |
| 理解项目 | 阅读当前项目，介绍主要模块及数据流程。 |
| 代码审核 | 搜索重复逻辑，列出可能的资源占用问题，先不修改。 |
| 修改程序 | 修复指定问题，说明修改文件并执行必要测试。 |
| 工程任务 | 运行指定计算程序，读取日志并整理结果。 |
| 文档处理 | 阅读授权目录中的文本资料，整理 Markdown 说明。 |

**权限边界：** 文件工具的访问范围受工作目录、权限及 Secret Guard 等规则限制；通用 PowerShell 使用当前 Windows 用户权限，不是完整的操作系统沙箱。只授权可信工作区，核对命令与文件差异，不要把密钥、个人资料或其他敏感数据暴露给 AI。撤销不等于整个工程或外部命令的事务回滚。

## 进阶功能

### 多平台并行

四个通道独立管理连接、工作目录、权限、审批与活动流水，可同时运行。例如 AI Studio 用于代码开发，DeepSeek 用于代码审核，Gemini 用于技术资料整理，ChatGPT 用于构建测试。可选择相同目录，但应避免多个 AI 同时修改同一文件。

### 长时间工程任务

对于编译、测试、数值仿真等耗时任务，使用异步预设任务或在允许 Shell 时使用异步 PowerShell 任务，按任务 ID 查询状态、增量读取输出和取消任务。网络断线后可重连查询原任务，不要直接重复启动。停止通道、切换工作区或退出软件会取消/回收执行；重新启动不会自动重跑。具体接口、保存规则及限制见 [高级使用指南](./WEBRIDGE.md)。

### 工作区上下文打包

通过「打包上下文」选择项目、子目录或 Git 变更，生成目录树、带行号源码或符号大纲，复制或保存为 Markdown。也可复制工作区速览作为 AI 的补充指令。上传前请确认所选内容符合数据使用要求。

## 常见问题

| 问题 | 排查方法 |
| --- | --- |
| Gemini 没有自定义应用入口 | 检查 Google 账号资格；WeBridge 无法替平台开启功能 |
| Tailscale 登录后无公网地址 | 核对 MagicDNS、HTTPS 和 Funnel 策略 |
| AI Studio / DeepSeek 扩展不显示 | 检查扩展启用、站点访问权限并刷新网页 |
| 扩展无法连接 / HTTP 401 | 确认本机服务已启动，重新复制含口令的认证地址 |
| HTTP 403 / Origin 拒绝 | 核对实际扩展 ID，信任对应来源并重连 |
| 本机端口冲突 | 在对应通道设置修改端口，或留空自动分配，再复制新地址 |
| ChatGPT 找不到 Tunnel | 确认组织、工作区关联、账号的 Tunnel 权限 |
| ChatGPT 配置速率限制 | 检查平台提示、Tunnel 状态和诊断记录；不要反复创建插件 |
| Session terminated / 会话 404 | 重新连接已有 ChatGPT 插件、刷新工具，从新对话测试 |
| AI 不能列出文件 | 检查「允许列出文件名」、工作目录与权限 |
| AI 不能修改或执行命令 | 检查权限、命令行开关和待审批请求 |
| 长任务断线 | 用原认证身份及任务 ID 查询；不要重复启动 |

## 开发与构建

普通用户只需发行版。开发者可参阅 [贡献规范](./CONTRIBUTING.md) 和 [高级使用指南](./WEBRIDGE.md) 了解运行环境、测试与源码结构。

在仓库根目录执行：

```powershell
npm ci
npm run build:exe
```

或运行 Windows 脚本 `start-webridge.cmd`（开发启动）和 `一键构建.bat`（构建便携版）。便携包默认生成在仓库上一级 `Portable/WeBridge.exe`。更新时先退出软件，再替换原路径的发行 EXE。

## 相关文档与开源说明

[更新日志](./CHANGELOG.md) · [高级使用指南](./WEBRIDGE.md) · [安全说明](./SECURITY.md) · [贡献规范](./CONTRIBUTING.md) · [第三方组件声明](./THIRD_PARTY_NOTICES.md) · [许可证](./LICENSE)

参考项目：[LocalBridge](https://github.com/zephyr7030/LocalBridge)。

WeBridge 是独立开源项目，与所接入的 AI 平台及第三方扩展不存在官方隶属关系。使用时请遵守相关平台服务条款及本仓库开源协议。文中的连接架构与流程图为示意，实际第三方页面以其当前界面为准。
