<div align="center">

<img src="./assets/icons/webridge.png" alt="WeBridge" width="96" />

# WeBridge

**Connect web AI to your local workspace**

v2.0.1 · Windows x64 · MCP · AI-assisted development · Portable

English | [简体中文](./README.md) | [Advanced guide (Chinese)](./WEBRIDGE.md)

</div>

WeBridge is a Windows desktop bridge that connects Gemini Web, Google AI Studio, DeepSeek Web and ChatGPT to local workspaces through the Model Context Protocol (MCP). Within the permissions you grant, AI can read project files, search code, edit programs, run commands and tests, and handle engineering tasks without repeated uploads or manual copying.

Four independent channels can run concurrently, with workspace selection, permissions, approvals, file-change undo, activity logs and connection diagnostics. WeBridge does not supply AI models or replace platform subscriptions or usage limits.

![WeBridge console](./assets/WeBridgeUI.png)

## Contents

- [Supported platforms and architecture](#supported-platforms-and-architecture)
- [Download and quick start](#download-and-quick-start)
- [Connect Gemini Web](#connect-gemini-web)
- [Connect Google AI Studio](#connect-google-ai-studio)
- [Connect DeepSeek Web](#connect-deepseek-web)
- [Connect ChatGPT](#connect-chatgpt)
- [Test the connection](#test-the-connection)
- [Daily use and permissions](#daily-use-and-permissions)
- [Advanced features](#advanced-features)
- [Troubleshooting](#troubleshooting)
- [Development and builds](#development-and-builds)

## Supported platforms and architecture

| Platform | Connection | Requirements |
| --- | --- | --- |
| <img src="./assets/icons/gemini-web.png" width="22" alt="" /> [Gemini Web](https://gemini.google.com/) | Tailscale Funnel + OAuth | Custom connected-app access and a Tailscale account |
| <img src="./assets/icons/ai-studio.png" width="22" alt="" /> [Google AI Studio](https://aistudio.google.com/) | Browser MCP extension + loopback HTTP | Compatible browser extension |
| <img src="./assets/icons/deepseek.svg" width="22" alt="" /> [DeepSeek Web](https://chat.deepseek.com/) | Browser MCP extension + loopback HTTP | Extension supporting DeepSeek |
| <img src="./assets/icons/chatgpt.svg" width="22" alt="" /> [ChatGPT](https://chatgpt.com/) | OpenAI Secure MCP Tunnel | Account and workspace with Tunnel and custom plugin access |

Set up only the platforms you need. Gemini Web and ChatGPT use custom apps; AI Studio and DeepSeek use browser extensions without a public tunnel.

```mermaid
flowchart TB
    G["Gemini Web"] <-->|MCP + OAuth| T["Tailscale Funnel"]
    A["Google AI Studio"] <-->|Tool calls and results| X["Browser MCP extension"]
    D["DeepSeek Web"] <-->|Tool calls and results| Y["Browser MCP extension"]
    C["ChatGPT"] <-->|Custom plugin| O["OpenAI Secure MCP Tunnel"]
    subgraph PC["Windows PC · WeBridge"]
      WG["Gemini Web channel"]
      WA["Google Studio channel<br/>127.0.0.1:38450"]
      WD["DeepSeek channel<br/>127.0.0.1:38451"]
      WC["GPT Chat channel<br/>127.0.0.1:38452"]
      P["Independent workspaces, permissions and approvals"]
      F["Read / search / edit files"]
      S["PowerShell / presets / engineering tasks"]
      WG & WA & WD & WC <--> P
      P <--> F & S
    end
    T <--> WG
    X <--> WA
    Y <--> WD
    O <--> WC
```

Ports are defaults; use the actual values displayed by WeBridge. Gemini Web uses public HTTPS. Keep the other three listeners on loopback.

## Download and quick start

### 1. Download and launch

Download the Windows x64 portable **WeBridge.exe** from the repository's [Releases page](../../releases) (subject to the actual release assets) and double-click it. Alternatively, download `WeBridge_2.0.1_x64-setup.exe` (administrator privileges required for installation). Verify the binaries with `SHA256SUMS.txt`. This release is unsigned.

End users do not need Rust, Node.js, Python, Go or a separately installed tunnel client. Windows must have a working [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/).

### 2. Choose a platform and workspace

Open the setup wizard at the top of WeBridge and select a platform, or switch to its tab. Choose the project folder AI should access, for example:

```text
D:\Projects\MyProject
```

For the first test, create a separate test folder with a plain UTF-8 file named `hello.txt` containing `Hello WeBridge`. Avoid granting an entire drive or important project at first.

### 3. Choose permissions

| Mode | Read permitted files | Create / edit files |
| --- | --- | --- |
| Read only | Automatic | Disabled |
| Read/write approval | Approval required | Approval required |
| Write approval only | Automatic | Approval required |
| Direct read/write | Automatic | Direct within permitted limits |

Start with read-only or write-approval mode and keep shell execution disabled. Enable file-name listing if you intend to test directory listing. Each channel has its own workspace and settings.

### 4. Complete platform setup

```mermaid
flowchart TD
    A["Download and launch WeBridge"] --> B["Open setup wizard"]
    B --> C{"Select platform"}
    C --> G["Gemini Web"]
    C --> E["AI Studio / DeepSeek"]
    C --> T["GPT Chat"]
    G --> G1["Choose workspace and permissions<br/>Sign in to Tailscale and add app"]
    E --> E1["Choose workspace and permissions<br/>Install extension and configure HTTP"]
    T --> T1["Save Tunnel credentials<br/>Choose workspace and create plugin"]
    G1 & E1 & T1 --> V["Test a read-only tool"]
    V --> Q{"Real file content returned?"}
    Q -->|Yes| R["Start using WeBridge"]
    Q -->|No| D["Inspect diagnostics and activity"]
```

Follow the relevant tutorial below. A ready indicator alone does not prove end-to-end tool access.

## Connect Gemini Web

Gemini Web uses a custom connected app and public MCP endpoint. No browser MCP extension is required.

### 1. Prepare accounts

Check that your [Gemini account](https://gemini.google.com/) supports custom connected apps ([Google's eligibility and setup guide](https://support.google.com/gemini/answer/17209137?hl=en)). Create or sign in to a [Tailscale account](https://tailscale.com/). WeBridge bundles a Funnel client; its embedded mode does not require the system Tailscale client.

### 2. Start the public bridge

1. Open the WeBridge setup wizard and select Gemini Web.
2. Choose a workspace and permissions, then start and connect.
3. On first use, open the browser login for Tailscale and authorize the node.
4. Return to WeBridge and copy the public MCP address displayed by the app.

Example only, not a usable endpoint:

```text
https://webridge.example.ts.net/mcp
```

If no address appears, check MagicDNS, HTTPS and the node's Funnel policy in the [Tailscale admin console](https://login.tailscale.com/admin). To reuse an existing system Tailscale node, select system mode in WeBridge settings. See the [Funnel documentation](https://tailscale.com/kb/1223/funnel).

### 3. Add an app in Gemini

Use the wizard's Gemini connected-app settings link, or open Connected Apps in Gemini settings. Add a custom app and paste the public MCP URL.

| Field | Value |
| --- | --- |
| MCP Server URL | Actual public HTTPS URL from WeBridge |
| App name, if requested | WeBridge |
| Authentication | OAuth 2.1; prefer automatic registration |
| Client ID / Secret | Normally not needed manually |

If Gemini explicitly requires manual OAuth credentials, expand the optional static OAuth section in the wizard, enter the actual redirect URI supplied by Gemini, generate credentials and enter them in Gemini.

### 4. Authorize and test

Review the app and authorization code in WeBridge and approve the request. Return to Gemini, select the connected app and follow [the connection test](#test-the-connection).

```mermaid
sequenceDiagram
    actor U as User
    participant W as WeBridge
    participant T as Tailscale Funnel
    participant G as Gemini
    U->>W: Select workspace and start
    W->>T: Sign in and enable Funnel
    T-->>W: Public HTTPS URL
    U->>G: Add MCP URL
    G->>W: OAuth request via Funnel
    W->>U: Show authorization request
    U->>W: Review and approve
    W-->>G: Authorization complete
    G->>W: MCP tool call
    W-->>G: Permitted result
```

For an existing connection, reconnect or reauthorize the same app before considering deletion and recreation.

## Connect Google AI Studio

The Google Studio tab connects [Google AI Studio](https://aistudio.google.com/) through a browser MCP extension and a local HTTP service. No public tunnel is required.

### 1. Install a browser extension

These are independent third-party projects:

| Extension | Download | Notes |
| --- | --- | --- |
| MCP SuperAssistant | [Chrome Web Store](https://chromewebstore.google.com/detail/mcp-superassistant/kngiafgkdnlkgmefdafaibkibegkcaef) · [GitHub](https://github.com/srbhptl39/MCP-SuperAssistant) | Supports AI Studio, DeepSeek and other sites |
| MCP SuperAssistant-G | [GitHub](https://github.com/andrewngcanton-gif/MCP-SuperAssistant-G) · [Releases](https://github.com/andrewngcanton-gif/MCP-SuperAssistant-G/releases) | Optional Gemini/AI Studio fork; compatibility depends on version |

Prefer the store version, or install a prebuilt extension manually according to its project instructions:

1. Download a built extension ZIP, not GitHub's automatic source archive. Extract it to a permanent folder.
2. Open `chrome://extensions/` in Chrome or `edge://extensions/` in Edge.
3. Enable developer mode and choose **Load unpacked**.
4. Select the folder containing `manifest.json`.
5. Enable the extension, grant the required site access and refresh AI Studio.

```mermaid
flowchart LR
    A["Install from store"] --> E["Enable extension"]
    B["Release ZIP"] --> C["Extract<br/>manifest.json"]
    C --> D["Developer mode<br/>Load unpacked"]
    D --> E
    E --> F["Refresh AI Studio"]
    F --> G["Open MCP sidebar"]
```

Use trusted sources and avoid enabling multiple extensions that inject tools into the same page. Extension UI and compatibility may change; consult the extension's own documentation.

### 2. Start WeBridge

Open Google Studio, select a workspace and permission mode, then start the bridge (the wizard calls this Start local direct connection).

Default listener:

```text
http://127.0.0.1:38450/mcp
```

Choose **Copy extension connection address**. The copied URL includes a per-channel access token; the plain listener above does not.

### 3. Configure the extension

Open the extension sidebar in AI Studio, then add or edit a server connection.

| Field | Value |
| --- | --- |
| Connection type | Streamable HTTP |
| Server URI / URL | Full authenticated URL copied from WeBridge |
| Authorization header | Not separately required with authenticated URL |

Alternatively, if custom headers are supported, use the plain listener URL and `Authorization: Bearer <access-token>`, copying the token from the WeBridge wizard or diagnostics. Use either method, not a public tunnel URL. WeBridge already supplies the HTTP MCP server; no additional SuperAssistant Proxy or npx process is required.

```mermaid
flowchart TD
    A["Copy extension connection address"] --> B["Extension connection settings"]
    B --> C["Streamable HTTP"]
    C --> D["Paste authenticated URL<br/>127.0.0.1:38450/mcp/token"]
    D --> E["Save and connect"]
    E --> F{"Tools available?"}
    F -->|Yes| G["Enable tools / System Instructions"]
    F -->|No| H["Check port, token and extension Origin"]
    G --> I["Run read-only test"]
```

### 4. Trust the extension Origin if required

If the origin is rejected, verify the actual extension ID in the browser's extension management page. Enter it in the WeBridge wizard, or enter the complete Origin (e.g. `chrome-extension://<32-character-id>`, no trailing slash) in channel settings. Confirm trust and reconnect only for an extension you recognize.

### 5. Enable tools and test

Check that the extension discovers WeBridge tools. Enable the tools you need. If the extension generates tool System Instructions, copy them into the AI Studio system instruction field or use the extension's automatic injection feature. Select a model and follow [the connection test](#test-the-connection).

## Connect DeepSeek Web

DeepSeek uses the same extension installation procedure but a separate port, token and workspace. Use MCP SuperAssistant or another extension explicitly supporting DeepSeek.

1. Open the Deepseek Web tab in WeBridge.
2. Choose a workspace and permissions, then start the bridge.
3. Copy the extension connection address from that tab.
4. Open [DeepSeek Web](https://chat.deepseek.com/) and the extension sidebar.
5. Select Streamable HTTP, paste the authenticated URL and connect.
6. Enable tools and instructions, then run [the connection test](#test-the-connection).

| Parameter | Default |
| --- | --- |
| Plain listener | `http://127.0.0.1:38451/deepseek/mcp` |
| Authenticated URL format | `http://127.0.0.1:38451/deepseek/mcp/<access-token>` |
| Protocol | Streamable HTTP |

Do not reuse the AI Studio token or address. When both platforms are connected, select the appropriate server in each site and check the corresponding channel's activity log.

## Connect ChatGPT

GPT Chat uses OpenAI Secure MCP Tunnel without Tailscale or a browser extension. The bundled Tunnel client establishes an outbound connection to OpenAI.

### 1. Create an OpenAI Tunnel

Open the GPT Chat setup wizard and use its Tunnel ID settings link. Alternatively, open [OpenAI Tunnels management](https://platform.openai.com/settings/organization/tunnels). Sign in, select the relevant organization and create a Tunnel associated with the intended ChatGPT workspace, not only the Platform organization. Copy the Tunnel ID.

Tunnel creators need Tunnels Read + Manage; the runtime and plugin operator need Read + Use. If you lack the required permissions, ask the organization administrator.

See [Secure MCP Tunnel](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels) and the [client onboarding guide](https://github.com/openai/tunnel-client/blob/master/docs/end-user-guide.md).

### 2. Create a Runtime API Key

Use the wizard's Runtime API Key settings link, or open [OpenAI Runtime API keys](https://platform.openai.com/settings/organization/api-keys). Select the organization and create a key for the Tunnel runtime. Choose Restricted and grant Tunnels Read + Use only; do not substitute an admin API key.

| Parameter | Purpose | Where to enter |
| --- | --- | --- |
| Tunnel ID | Identifies the Tunnel | WeBridge and ChatGPT plugin |
| Runtime API Key | Authenticates the local Tunnel client | WeBridge credentials only |

Never put the key in a chat, public screenshot or Git repository.

### 3. Configure and start WeBridge

1. Enter the Tunnel ID and Runtime API Key in the GPT Chat wizard and save credentials.
2. Select a project folder and permissions (read-only recommended initially).
3. Start the bridge and check the service and Tunnel readiness.

The key is stored in Windows Credential Manager. No separate client install or client configuration file is required. The default local listener is `http://127.0.0.1:38452/mcp`; **do not paste that URL into ChatGPT**.

### 4. Create a ChatGPT custom plugin

Use the wizard's ChatGPT plugin settings link, enable developer mode where available, and open the new plugin page.

| Field | Value |
| --- | --- |
| Name | WeBridge |
| Description | Local workspace bridge |
| Connection type | Tunnel |
| Tunnel ID | Same ID saved in WeBridge |
| App authentication | No authentication (for this WeBridge setup) |

The app authentication setting does not disable Tunnel access controls; the local client still authenticates with its runtime key.

```mermaid
flowchart TB
    subgraph Cloud["OpenAI platform"]
      P["Platform organization<br/>Create Tunnel and associate workspace"]
      ID["Tunnel ID"]
      K["Runtime API Key<br/>Tunnels Read + Use"]
      C["ChatGPT custom plugin<br/>Connection: Tunnel"]
      T["Secure MCP Tunnel"]
      P --> ID & K
      ID --> C
      C <--> T
    end
    subgraph Local["Windows PC"]
      W["WeBridge GPT Chat wizard<br/>Save ID and key"]
      B["Bundled Tunnel client"]
      M["Local MCP gateway<br/>Workspace and permissions"]
      W --> B
      B <--> M
    end
    ID & K --> W
    B <-->|Secure outbound connection| T
```

Reconnect an existing plugin with the same Tunnel ID and refresh its tools rather than repeatedly recreating it. In a new ChatGPT conversation, select the plugin and test actual tool calls.

## Test the connection

Send this read-only prompt to the connected AI:

```text
Use WeBridge tools to list the files in the authorized workspace.
Read hello.txt and return its contents. Do not edit files or run commands.
```

Replace hello.txt with a known UTF-8 test file if necessary. For GPT Chat, you can also ask:

```text
Call workspace_context, then use filesystem with the list action.
Perform read-only operations.
```

Verify that AI returns real workspace content, the corresponding WeBridge channel records the tool call, and the action respects permissions.

```mermaid
flowchart LR
    A["Local listener"] --> B["Transport / tunnel"]
    B --> C["Authentication / Origin"]
    C --> D["MCP session"]
    D --> E["Tool discovery"]
    E --> F["Actual tool response"]
```

A ready listener, connected tunnel or past successful request is not proof that the current conversation can call tools.

## Daily use and permissions

| Operation | How to use |
| --- | --- |
| Switch workspace | Choose a new folder in the channel; old tasks and pending approvals are cancelled or cleared |
| Read files | Ask AI to read a file, directory or code module |
| Edit files | Review the proposed difference and approve/reject in approval modes |
| Undo | Use change history for supported file edits; conflicts are checked |
| Shell | Enable shell execution; auto-approval requires direct read/write mode |
| Activity | Inspect tool calls, approvals, responses and errors in the channel |
| Auto-connect | Configure channel auto-connect and Windows startup as needed |

```mermaid
flowchart TD
    A["AI requests tool action"] --> B{"Workspace and permission check"}
    B -->|Denied| R["Return rejection"]
    B -->|Directly allowed| E["Execute"]
    B -->|Approval needed| U{"User reviews"}
    U -->|Reject| R
    U -->|Approve| E
    E --> L["Return result / activity"]
    E -->|Supported file edit| H["Change history"]
    H --> J["User chooses undo"]
    J --> K["Restore after conflict check"]
```

| Scenario | Example prompt |
| --- | --- |
| Understand a project | Read the project and explain its modules and data flow. |
| Code review | Find redundant logic and resource issues without changing files. |
| Edit a program | Fix this issue, summarize edits and run the relevant tests. |
| Engineering task | Run the specified simulation and summarize its output. |
| Documentation | Read the authorized text files and organize a Markdown guide. |

File tools respect workspace limits, permissions and Secret Guard rules. General PowerShell runs with the current Windows user privileges and is not an OS sandbox. Review commands and file changes, authorize trusted folders only, and do not expose secrets or sensitive data. Undo does not roll back arbitrary commands or entire projects.

## Advanced features

### Concurrent channels

Run all four channels independently, each with its own workspace, settings and activity feed. For example, use AI Studio for coding, DeepSeek for review, Gemini for technical material and ChatGPT for builds. Avoid simultaneous writes to the same file even when channels are independent.

### Long-running tasks

Use asynchronous preset tasks or asynchronous PowerShell tasks (when shell is permitted) for compilation, testing, simulation and batch processing. Query the task ID, read incremental output or cancel it. Reconnect and inspect the original task after a network interruption instead of submitting duplicates. Stopping a channel, switching workspace or exiting requests cancellation; restarting does not rerun tasks automatically. See the [advanced guide](./WEBRIDGE.md) for limits and persistence.

### Package workspace context

Use the context packaging feature to select the project, a subfolder or Git changes. Export a directory tree, numbered source code or symbol outline as Markdown, or copy a workspace overview into AI instructions. Review content before sharing.

## Troubleshooting

| Problem | Check |
| --- | --- |
| Gemini has no custom app option | Google account eligibility |
| No public Tailscale URL | MagicDNS, HTTPS and Funnel policy |
| Extension not visible | Enabled status, site access and page refresh |
| Extension HTTP 401 | Start bridge and copy the full authenticated URL again |
| HTTP 403 / rejected Origin | Verify extension ID, trust the correct Origin and reconnect |
| Port conflict | Change channel port or leave blank for automatic allocation |
| Tunnel missing in ChatGPT | Organization/workspace association and permissions |
| ChatGPT configuration rate limit | Platform message, Tunnel status and diagnostics; avoid repeated plugin creation |
| Session terminated / HTTP 404 | Reconnect existing plugin, refresh tools, test in new conversation |
| Cannot list files | File-name listing setting, permissions and workspace |
| Cannot edit or run commands | Permission mode, shell switch and pending approvals |
| Long task disconnected | Query original task as the same authenticated identity; do not restart blindly |

## Development and builds

End users only need the release executable. See [CONTRIBUTING](./CONTRIBUTING.md) and the [advanced guide](./WEBRIDGE.md) for development requirements and testing.

From the repository root:

```powershell
npm ci
npm run build:exe
```

Or use `start-webridge.cmd` for development and `一键构建.bat` for the portable build. The portable executable is generated at `../Portable/WeBridge.exe`. To update, exit WeBridge and replace the release executable at its existing path.

## Documentation and license

[Changelog](./CHANGELOG.md) · [Advanced guide](./WEBRIDGE.md) · [Security](./SECURITY.md) · [Contributing](./CONTRIBUTING.md) · [Third-party notices](./THIRD_PARTY_NOTICES.md) · [License](./LICENSE)

Reference project: [LocalBridge](https://github.com/zephyr7030/LocalBridge).

WeBridge is an independent open-source project, not an official product of the connected platforms or browser extensions. Follow the respective terms of service and repository license. Diagrams illustrate connection paths; external UI may vary with version.
