import { ChannelSettings, GptChannelPanel, GptSettingsDialog, MatrixSettingsDialog } from "../components/ChannelMatrixPanels";
import { GptTunnelWizardDialog } from "../components/GptTunnelWizardDialog";
import type { ChannelSnapshot } from "../hooks/useChannelMatrix";
import { SetupWizard } from "../components/SetupWizard";
import { WorkspaceContext } from "../components/WorkspaceContext";
import { WebBridgeDiagnosticsModal } from "../components/WebBridgeDiagnosticsModal";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { WeBridge, isToolCallLog, type WebBridgeStatus } from "../components/WeBridge";
import { collapseDiffContext, computeLineDiff } from "../components/webBridgeDiff";
import { bridgeChannelForPage, collapseCompletedStartLogs, parseActivityLog } from "../components/webBridgeTypes";

describe("webBridgeDiff", () => {
  it("computes line-level additions, deletions, and Chinese UTF-8 edits", () => {
    const before = "第一行\n第二行\n第三行\n第四行";
    const after = "第一行\n第二行（已修改）\n新增行\n第四行";
    const diff = computeLineDiff(before, after);

    expect(diff.some((l) => l.kind === "del" && l.text === "第二行")).toBe(true);
    expect(diff.some((l) => l.kind === "del" && l.text === "第三行")).toBe(true);
    expect(diff.some((l) => l.kind === "add" && l.text === "第二行（已修改）")).toBe(true);
    expect(diff.some((l) => l.kind === "add" && l.text === "新增行")).toBe(true);
    expect(diff.some((l) => l.kind === "same" && l.text === "第一行")).toBe(true);
    expect(diff.some((l) => l.kind === "same" && l.text === "第四行")).toBe(true);
  });

  it("collapses long unchanged context runs into hunk rows", () => {
    const lines = Array.from({ length: 20 }, (_, i) => `line ${i + 1}`);
    const modified = [...lines];
    modified[10] = "line 11 changed";

    const rows = collapseDiffContext(computeLineDiff(lines.join("\n"), modified.join("\n")), 2);
    expect(rows.some((r) => r.kind === "hunk")).toBe(true);
    expect(rows.some((r) => r.kind === "add" && r.text === "line 11 changed")).toBe(true);
  });
});

it("includes preset starts, completions and failures in the tool log filter", () => {
  expect(isToolCallLog("执行预设命令: test")).toBe(true);
  expect(isToolCallLog("预设命令完成: test (code=None, 60000ms, 超时)")).toBe(true);
  expect(isToolCallLog("预设命令失败: test")).toBe(true);
  expect(isToolCallLog("执行 PowerShell: Write-Output 1")).toBe(true);
  expect(isToolCallLog("PowerShell 完成: Write-Output 1 (code=Some(0), 32ms)")).toBe(true);
  expect(isToolCallLog("PowerShell 失败: bad")).toBe(true);
  expect(isToolCallLog("待审批 PowerShell 命令: Write-Output 1")).toBe(true);
  expect(isToolCallLog("建立新的 MCP 会话")).toBe(false);
  expect(parseActivityLog("预设命令完成: test (code=Some(1), 50ms)"))
    .toMatchObject({ outcome: "error", statusLabel: "失败" });
  expect(parseActivityLog("预设命令完成: test (code=None, 60000ms, 超时)"))
    .toMatchObject({ outcome: "error", statusLabel: "超时" });
  expect(parseActivityLog("PowerShell 完成: npm test (code=Some(0), 40ms)"))
    .toMatchObject({ action: "执行命令", outcome: "ok", statusLabel: "完成" });
  expect(parseActivityLog("PowerShell 完成: npm test (code=Some(2), 40ms)"))
    .toMatchObject({ action: "执行命令", outcome: "error", statusLabel: "失败" });
  const collapsed = collapseCompletedStartLogs([
    { tsMs: 1000, message: "执行 PowerShell: Write-Output 1" },
    { tsMs: 1100, message: "PowerShell 完成: Write-Output 1 (code=Some(0), 20ms)" },
    { tsMs: 1200, message: "执行预设命令: npm-test" },
  ]);
  expect(collapsed.map((item) => item.message)).toEqual([
    "PowerShell 完成: Write-Output 1 (code=Some(0), 20ms)",
    "执行预设命令: npm-test",
  ]);
});

it("renders the three context scopes, both output forms and the workspace summary action", () => {
  const html = renderToStaticMarkup(<WorkspaceContext folder="D:/work/demo" onClose={() => undefined} />);
  for (const label of ["整个工作目录", "指定子目录", "Git 未提交改动", "完整代码（带行号）",
    "目录树和符号大纲", "复制工作区速览"]) {
    expect(html).toContain(label);
  }
});

describe("WeBridge setup wizard", () => {
  it("opens on a fresh configuration and leaves existing workspaces on the main page", () => {
    const fresh = { folder: "", tunnelMode: "tailscale", rememberFolders: true,
      permissionLevel: "autoRead", allowListFiles: true, wakeOnApproval: true } as const;
    const firstRun = renderToStaticMarkup(<WeBridge initialConfig={fresh} />);
    expect(firstRun).toContain("选择要接入的 AI");
    expect(firstRun).toContain("跳过，直接进入主界面");
    expect(firstRun).not.toContain("实时流水");
    for (const previous of [
      { ...fresh, deepseekFolder: "D:/existing" },
      { ...fresh, recentFolders: ["D:/remembered"] },
      { ...fresh, onboardingCompleted: true },
    ]) {
      const existing = renderToStaticMarkup(<WeBridge initialConfig={previous} />);
      expect(existing).toContain("接入向导");
      expect(existing).not.toContain("选择要接入的 AI");
    }
  });

  it("shows Tailscale login and exact extension origins for the two loopback channels", () => {
    const noop = () => undefined;
    const base = {
      step: 3, channel: "web", folder: "D:/project", permission: "autoRead", port: "38450",
      invalidPort: false, tunnel: { mode: "tailscale", state: "needs_login", publicBaseUrl: null,
        authUrl: "https://login.tailscale.com/a/example", severity: null, detail: null },
      url: null, running: true, oauthReady: false, oauthApprovals: null,
      staticCreds: null, busy: false, onStep: noop, onChooseChannel: noop, onChooseFolder: noop,
      onPermission: noop, onPort: noop, onStart: noop, onRetry: noop, onFinish: noop, onGuideLink: noop,
      onLogin: noop, onCopy: noop, onCopyConnection: noop, onTrustExtension: noop, onCreateStaticClient: noop,
    } as const;
    const web = renderToStaticMarkup(<SetupWizard {...base} />);
    expect(web).toContain("打开浏览器登录 Tailscale");
    expect(web).toContain("打开 Tailscale 控制台");
    for (const channel of ["local", "deepSeek"] as const) {
      const origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
      const loopback = renderToStaticMarkup(<SetupWizard {...base} channel={channel}
        url="http://127.0.0.1:38450/mcp" loopbackGuide={{ rejectedOrigin: origin, receivedRequest: false }} />);
      expect(loopback).toContain(origin);
      expect(loopback).toContain("信任该扩展并重连");
      expect(loopback).toContain("Streamable HTTP");
    }
    const step2Wizard = renderToStaticMarkup(
      <SetupWizard {...base} step={2} shellEnabled={true} onToggleShellEnabled={noop} />,
    );
    expect(step2Wizard).toContain("启用命令行");
  });
});

describe("WeBridge component", () => {
  it("keeps setup on the Web page in the settings and project dialogs", () => {
    const html = renderToStaticMarkup(<WeBridge />);
    expect(html).toContain("Gemini Web");
    expect(html).toContain("Google Studio");
    expect(html).toContain("启动桥接");
    expect(html).toContain("Deepseek Web");
    expect(html).toContain("自动桥接");
    expect(html).toContain("启用Shell");
    expect(html.indexOf('aria-label="当前策略"')).toBeLessThan(html.indexOf('class="wb-workspace-directory"'));
    expect(html).toMatch(/wb-workspace-directory.*?<strong class="wb-workspace-heading">工作目录<\/strong>.*?aria-label="切换 工作目录"[^>]*>切换/);
    expect(html.match(/data-state="offline"/g)).toHaveLength(4);
    expect(html).not.toContain("wb-page-dot");
    expect(html).not.toContain("打包范围");
    expect(html).not.toContain("节点名称");
    expect(html).not.toContain("自动记忆工作目录");

    const settings = renderToStaticMarkup(<WeBridge initialModal="settings" />);
    expect(settings).toContain('<option value="embedded" selected="">内置</option>');
    expect(settings).toContain("webridge");
    expect(settings).toContain("预设命令白名单");
    expect(settings).toContain("启用命令行");
    expect(settings).toContain("命令行免审批");
    expect(settings).toMatch(/命令行免审批<\/span><input(?![^>]*checked)[^>]*disabled=""[^>]*role="switch"|命令行免审批<\/span><input[^>]*role="switch"[^>]*disabled=""/);
    expect(settings.match(/role="switch"/g)).toHaveLength(5);
    expect(settings).not.toContain("桥接开关");
    expect(settings).not.toContain("全部启动");
    expect(settings).not.toContain("全部停止");
    expect(settings).not.toContain("全部已启动通道的实时流水");
    expect(html).not.toContain("全部已启动通道的实时流水");
    expect(html).toMatch(/<button type="button" class="wb-page-btn\s*"[^>]*><span class="wb-page-icon" data-state="offline" aria-hidden="true"><span class="wb-page-icon-muted"[^>]*chatgpt\.svg[^>]*><\/span><\/span><span>GPT Chat<\/span>/);
    expect(settings).not.toContain("域名格式");
    expect(settings).not.toContain("Token 消耗");
    expect(settings).not.toContain("Google Studio 本机回环设置");

    const projects = renderToStaticMarkup(<WeBridge initialModal="projects" />);
    expect(projects).toContain("切换 Gemini Web 工作目录");
    expect(projects).toContain("选择其他文件夹");
    expect(projects).not.toContain("自动记忆目录");
    expect(html).toContain("wb-feed-empty-icon");
  });

  it("shows approvals and a mixed activity feed without exposing settings on the main screen", () => {
    const runningStatus: WebBridgeStatus = {
      port: 54321,
      folder: "D:\\work\\demo",
      recentFolders: ["D:\\work\\demo", "D:\\work\\other-project"],
      rememberFolders: true,
      permissionLevel: "directReadWrite",
      allowListFiles: true,
      autoStart: true,
      presets: [
        {
          name: "cargo-test",
          command: "cargo",
          args: ["test", "--manifest-path", "src-tauri/Cargo.toml", "web_bridge"],
          description: "运行 Rust 网页桥接单元测试",
        },
      ],
      tunnel: {
        mode: "tailscale",
        state: "ready",
        publicBaseUrl: "https://desktop-demo.tail.ts.net",
        detail: "Tailscale Funnel 已就绪",
        severity: null,
      },
      mcpUrl: "https://desktop-demo.tail.ts.net/mcp",
      pendingOAuth: [
        {
          reqId: "oauth-req-1",
          verifyCode: "ABC-234",
          clientId: "gwb_client_1",
          clientName: "Gemini Web",
          clientUri: "",
          redirectHost: "gemini.google.com",
          redirectUri: "https://gemini.google.com/cb",
          scope: "gemini.files",
          isLoopback: false,
          createdAtMs: 1000,
          expiresAtMs: Date.now() + 120_000,
        },
      ],
      approvedClients: [
        {
          id: "gwb_client_approved",
          name: "Gemini Approved",
          clientUri: "",
          redirectHosts: ["gemini.google.com"],
          scope: "gemini.files",
          authorizedAtMs: 1000,
          lastUsedAtMs: 2000,
          accessExpiresAtMs: Date.now() + 60_000,
          hasRefreshToken: true,
          isStatic: false,
        },
      ],
      pending: [
        {
          id: "gb-file-1",
          action: "replace",
          path: "notes.txt",
          before: "old",
          after: "new",
          createdAtMs: 1000,
          expiresAtMs: Date.now() + 120_000,
        },
      ],
      recentChanges: [
        {
          id: "gb-chg-1",
          action: "edit",
          path: "README.md",
          before: "before text",
          after: "after text",
          afterSha256: "0".repeat(64),
          createdAtMs: 1000,
          reverted: false,
        },
      ],
      logs: [
        { tsMs: 1200, message: "MCP 工具调用: read_files" },
        { tsMs: 1100, message: "Tailscale Funnel 就绪" },
      ],
    };

    const html = renderToStaticMarkup(<WeBridge initialStatus={runningStatus} />);
    expect(html).toContain("Gemini Web 桥接已就绪");
    expect(html).toContain("复制 MCP 地址");
    expect(html).toContain("停止");
    expect(html).toContain("D:\\work\\demo");
    expect(html).toContain("直接读写");
    expect(html).toContain("全部批准");
    expect(html).toContain("ABC-234");
    expect(html).toContain("notes.txt");
    expect(html).toContain("实时流水");
    expect(html).toContain('class="wb-activity-event"');
    expect(html).toContain('class="wb-workspace-badge wb-badge-info"');
    expect(html).toContain('class="wb-workspace-project">demo');
    expect(html).toContain("README.md");
    expect(html).toContain("撤销");
    expect(html.indexOf("read_files")).toBeLessThan(html.indexOf("README.md"));
    expect(html).not.toContain("Tailscale Funnel 就绪");
    expect(html).not.toContain("OAuth 凭据");
    expect(html).not.toContain("other-project");

    const dual: WebBridgeStatus = {
      ...runningStatus,
      webRunning: true,
      localRunning: true,
      localFolder: "D:\\work\\studio",
      localPermissionLevel: "approval",
      localAutoStart: false,
      localMcpUrl: "http://127.0.0.1:38450/mcp",
      recentFolders: [...runningStatus.recentFolders, "D:\\work\\studio"],
      localPending: [{ ...runningStatus.pending[0], id: "studio-approval", path: "studio-review.txt" }],
      localRecentChanges: [{ ...runningStatus.recentChanges[0], id: "studio-change", path: "studio-change.txt" }],
      localLogs: [{ tsMs: 1300, message: "MCP 工具调用: studio_command" }],
      presetTasks: [{ task_id: "gb-task-test", preset: "web-preset", state: "running",
        terminal: false, exit_code: null, created_at_ms: 1000, finished_at_ms: null,
        cancellation_requested: false, stdout_bytes: 2048, stderr_bytes: 0 }],
    };
    dual.localPresetTasks = [{ ...dual.presetTasks![0], task_id: "studio-task", preset: "studio-preset" }];
    const dualWeb = renderToStaticMarkup(<WeBridge initialStatus={dual} />);
    expect(dualWeb).toContain('aria-label="工作目录"');
    expect(dualWeb).toContain("D:\\work\\demo");
    expect(dualWeb).toContain("web-preset");
    expect(dualWeb).toContain("停止桥接");
    expect(dualWeb).toContain("取消任务");
    expect(dualWeb).toContain("ABC-234");
    expect(dualWeb).toContain("notes.txt");
    expect(dualWeb).toContain("README.md");
    expect(dualWeb).toContain('Google Studio</span><span class="wb-page-badge" aria-label="1 项待审批">1');
    for (const localText of ["D:\\work\\studio", "studio-review.txt", "studio-change.txt", "studio_command", "studio-preset"]) {
      expect(dualWeb).not.toContain(localText);
    }

    const dualStudio = renderToStaticMarkup(<WeBridge initialStatus={dual} initialPage="aistudio" />);
    expect(dualStudio).toContain('aria-label="工作目录"');
    expect(dualStudio).toContain("Google Studio 桥接已就绪");
    expect(dualStudio).toContain("D:\\work\\studio");
    expect(dualStudio).toContain("http://127.0.0.1:38450/mcp");
    expect(dualStudio).toContain("复制扩展连接地址");
    expect(dualStudio).not.toContain("复制 Bearer 口令");
    expect(dualStudio).toContain("停止桥接");
    expect(dualStudio).toContain("打包项目上下文");
    expect(dualStudio).toContain("打包上下文");
    expect(dualStudio).not.toContain("打包范围");
    expect(dualStudio).not.toContain("wb-local-details");
    expect(dualStudio).toContain("读写审批");
    expect(dualStudio).toContain("studio-review.txt");
    expect(dualStudio).toContain("studio-change.txt");
    expect(dualStudio).toContain("studio_command");
    expect(dualStudio).toContain("studio-preset");
    expect(dualStudio).toContain("撤销");
    expect(dualStudio).toContain('Gemini Web</span><span class="wb-page-badge" aria-label="2 项待审批">2');
    expect(dualStudio.indexOf("Google Studio 桥接已就绪")).toBeLessThan(dualStudio.indexOf("实时流水"));
    for (const webText of ["D:\\work\\demo", "ABC-234", "notes.txt", "README.md", "read_files", "web-preset"]) {
      expect(dualStudio).not.toContain(webText);
    }

    const studioProjects = renderToStaticMarkup(
      <WeBridge initialStatus={dual} initialPage="aistudio" initialModal="projects" />,
    );
    expect(studioProjects).toContain("切换 Google Studio 工作目录");
    expect(studioProjects).toContain("移除记忆目录 D:\\work\\demo");
    expect(studioProjects).toMatch(/D:\\work\\studio<\/span>.*?aria-current="true"/);

    const studioSettings = renderToStaticMarkup(
      <WeBridge initialStatus={dual} initialPage="aistudio" initialModal="settings" />,
    );
    expect(studioSettings).toContain('aria-label="权限模式"');
    expect(studioSettings).toContain("启动时自动连接");
    expect(studioSettings).toMatch(/aria-checked="true"[^>]*>读写审批/);

    const diagnostics = renderToStaticMarkup(<WeBridge initialStatus={dual} initialModal="diagnostics" />);
    expect(diagnostics).toContain("[Gemini Web] MCP 工具调用: read_files");
    expect(diagnostics).toContain("[Google Studio] MCP 工具调用: studio_command");
    expect(diagnostics).toContain('aria-label="日志通道"');
    expect(diagnostics.indexOf("[Google Studio] MCP")).toBeLessThan(diagnostics.indexOf("[Gemini Web] MCP"));

    const threeChannels: WebBridgeStatus = {
      ...dual,
      deepseekRunning: true,
      deepseekFolder: "D:/work/deep-project",
      deepseekPermissionLevel: "directReadWrite",
      deepseekShellEnabled: false,
      deepseekShellAutoApprove: false,
      deepseekAutoStart: true,
      deepseekMcpUrl: "http://127.0.0.1:38451/deepseek/mcp",
      deepseekPending: [{ ...dual.localPending![0], id: "deep-approval", path: "deep-review.txt" }],
      deepseekRecentChanges: [{ ...dual.localRecentChanges![0], id: "deep-change", path: "deep-change.txt" }],
      deepseekPresetTasks: [{ ...dual.localPresetTasks[0], task_id: "deep-task", preset: "deep-preset" }],
      deepseekLogs: [{ tsMs: 1400, message: "MCP 工具调用: deep_command" }],
    };
    const deepseek = renderToStaticMarkup(
      <WeBridge initialStatus={threeChannels} initialPage="deepseek" />,
    );
    for (const text of [
      'class="wb-workspace-bar" aria-label="工作目录"', "Deepseek Web 桥接已就绪",
      'aria-label="D:/work/deep-project"',
      "http://127.0.0.1:38451/deepseek/mcp", "deep-review.txt", "deep-change.txt",
      "deep-preset", "deep_command", "复制扩展连接地址", "停止桥接", 'aria-pressed="true" aria-label="自动桥接：开"',
      'aria-pressed="false" aria-label="启用Shell：关"',
    ]) {
      expect(deepseek).toContain(text);
    }
    for (const text of ["studio-review.txt", "studio-change.txt", "studio-preset", "studio_command", "web-preset", "38450/mcp", "复制 Bearer 口令"]) {
      expect(deepseek).not.toContain(text);
    }
    const otherPage = renderToStaticMarkup(<WeBridge initialStatus={threeChannels} initialPage="aistudio" />);
    expect(otherPage).toContain('Deepseek Web</span><span class="wb-page-badge" aria-label="1 项待审批">1');
    expect(otherPage).not.toContain("deep-review.txt");
    expect(otherPage.match(/data-state="connected"/g)).toHaveLength(3);
    expect(bridgeChannelForPage.deepseek).toBe("deepSeek");
    expect(dualWeb).toContain('aria-pressed="true" aria-label="启用Shell：开"');
    const deepSettings = renderToStaticMarkup(
      <WeBridge initialStatus={threeChannels} initialPage="deepseek" initialModal="settings" />,
    );
    expect(deepSettings).toMatch(/启用命令行<\/span><input(?![^>]*checked)[^>]*role="switch"/);
    expect(deepSettings).toMatch(/命令行免审批<\/span><input(?![^>]*checked)[^>]*role="switch"[^>]*disabled=""/);
    expect(deepSettings).toMatch(/启动时自动连接<\/span><input[^>]*checked/);
    const studioAutoApprove = renderToStaticMarkup(
      <WeBridge
        initialStatus={{
          ...threeChannels,
          localPermissionLevel: "directReadWrite",
          localShellEnabled: true,
          localShellAutoApprove: true,
        }}
        initialPage="aistudio"
        initialModal="settings"
      />,
    );
    expect(studioAutoApprove).toMatch(/命令行免审批<\/span><input[^>]*role="switch"[^>]*checked=""/);
    expect(studioAutoApprove).not.toMatch(/命令行免审批<\/span><input[^>]*disabled=""/);
    expect(deepSettings).toContain("Deepseek Web 本机回环设置");
    expect(deepSettings).toContain('value="38451"');
    expect(deepSettings).not.toContain('value="38450"');
    const deepProjects = renderToStaticMarkup(
      <WeBridge initialStatus={threeChannels} initialPage="deepseek" initialModal="projects" />,
    );
    expect(deepProjects).toContain("切换 Deepseek Web 工作目录");
    const allDiagnostics = renderToStaticMarkup(
      <WeBridge initialStatus={threeChannels} initialPage="deepseek" initialModal="diagnostics" />,
    );
    expect(allDiagnostics).toContain("Deepseek Web 回环");
    expect(allDiagnostics).toContain("[Deepseek Web] MCP 工具调用: deep_command");
    expect(allDiagnostics).toContain('<option value="deepSeek">Deepseek Web</option>');

    const reconnecting = renderToStaticMarkup(<WeBridge initialStatus={{
      ...runningStatus,
      mcpUrl: null,
      tunnel: { ...runningStatus.tunnel, state: "reconnecting", detail: "等待本机回环监听恢复" },
    }} />);
    expect(reconnecting).toContain("正在重连隧道");
    expect(reconnecting).toContain('data-state="connecting"');
    expect(reconnecting).toContain("重新授权");

    const faulted: WebBridgeStatus = {
      ...runningStatus,
      mcpUrl: null,
      tunnel: { ...runningStatus.tunnel, state: "error" },
    };
    const embeddedFaulted = renderToStaticMarkup(<WeBridge initialStatus={faulted} />);
    expect(embeddedFaulted).toContain("重新授权");
    const systemFaulted = renderToStaticMarkup(<WeBridge initialStatus={{ ...faulted, tailscaleEngine: "system" }} />);
    expect(systemFaulted).not.toContain("重新授权");
    const confirmation = renderToStaticMarkup(<WeBridge initialStatus={faulted} initialModal="reauthorize" />);
    expect(confirmation).toContain("Web 桥接将短暂离线");
    expect(confirmation).toContain("确认重新授权");
    expect(html).toContain("-webkit-mask-image");
    expect(reconnecting).toContain("等待本机回环监听恢复");
    expect(reconnecting).not.toContain("复制 MCP 地址");

    const projects = renderToStaticMarkup(<WeBridge initialStatus={runningStatus} initialModal="projects" />);
    expect(projects).toContain("移除记忆目录 D:\\work\\other-project");
    expect(projects).toContain('aria-current="true"');
  });

  it("shows the loopback address and exposes Tailscale errors", () => {
    const localStatus: WebBridgeStatus = {
      port: 54321,
      folder: "D:\\work\\demo",
      recentFolders: [],
      rememberFolders: false,
      permissionLevel: "autoRead",
      allowListFiles: true,
      autoStart: false,
      presets: [],
      tunnel: {
        mode: "local",
        state: "local",
        publicBaseUrl: null,
        detail: "仅本机回环监听，不暴露公网地址",
        severity: null,
      },
      mcpUrl: "http://127.0.0.1:54321/mcp",
      pendingOAuth: [],
      approvedClients: [],
      pending: [],
      recentChanges: [],
      logs: [],
    };

    const localHtml = renderToStaticMarkup(
      <WeBridge initialStatus={localStatus} initialPage="aistudio" />,
    );
    expect(localHtml).toContain("Google Studio 桥接已就绪");
    expect(localHtml).toContain("打包项目上下文");
    expect(localHtml).toContain("打包上下文");
    expect(localHtml).toContain("复制扩展连接地址");
    expect(localHtml).not.toContain("复制 Bearer 口令");
    expect(localHtml).toContain("http://127.0.0.1:54321/mcp");
    expect(localHtml).not.toContain("打包范围");
    expect(localHtml).not.toContain("浏览器扩展本机直连");
    expect(localHtml).not.toContain("OAuth 凭据");
    expect(localHtml).toContain("实时流水");

    const contextModal = renderToStaticMarkup(
      <WeBridge initialStatus={localStatus} initialPage="aistudio" initialModal="context" />,
    );
    expect(contextModal).toContain("打包项目上下文");
    expect(contextModal).toContain("整个工作目录");
    expect(contextModal).toContain("指定子目录");
    expect(contextModal).toContain("Git 未提交改动");
    expect(contextModal).toContain("完整代码（带行号）");
    expect(contextModal).toContain("目录树和符号大纲");
    expect(contextModal).toContain("生成上下文");
    expect(contextModal).toContain("复制工作区速览");

    const emptyContextModal = renderToStaticMarkup(
      <WeBridge initialPage="aistudio" initialModal="context" />,
    );
    expect(emptyContextModal).toContain("请先选择工作目录后再打包上下文");
    expect(emptyContextModal).toContain("选择工作目录");

    const localSettings = renderToStaticMarkup(
      <WeBridge initialStatus={localStatus} initialPage="aistudio" initialModal="settings" />,
    );
    expect(localSettings).toContain("Google Studio 本机直连");
    expect(localSettings).not.toContain("OAuth 凭据");
    expect(localSettings).not.toContain("Tailscale 引擎");
    const alternatePage = renderToStaticMarkup(<WeBridge initialStatus={localStatus} initialPage="web" />);
    expect(alternatePage).toContain("D:\\work\\demo");
    expect(alternatePage).toContain("启动桥接");
    expect(alternatePage).not.toContain("打包范围");

    const loginHtml = renderToStaticMarkup(<WeBridge initialStatus={{
      ...localStatus,
      mcpUrl: null,
      tunnel: {
        mode: "tailscale", state: "needs_login", publicBaseUrl: null,
        detail: "需要登录 Tailscale", authUrl: "https://login.tailscale.com/a/fixture", severity: null,
      },
    }} />);
    expect(loginHtml).toContain("需要登录 Tailscale");
    expect(loginHtml).toContain("打开浏览器登录 Tailscale");
    expect(loginHtml).toContain("复制登录链接");
    expect(loginHtml).not.toContain("重置 Tailscale 登录");
    expect(loginHtml).not.toContain("https://login.tailscale.com/a/fixture");

    const errorHtml = renderToStaticMarkup(
      <WeBridge

        initialStatus={{
          ...localStatus,
          tunnel: {
            mode: "tailscale",
            state: "error",
            publicBaseUrl: null,
            detail: "Tailscale 未登录",
            severity: "error",
          },
          mcpUrl: null,
        }}
      />,
    );
    expect(errorHtml).toContain("Web 桥接连接异常");
    expect(errorHtml).toContain("Tailscale 未登录");
    expect(errorHtml).toContain("检查设置");
  });

  it("keeps presets and OAuth in settings and raw logs in diagnostics", () => {
    const baseStatus: WebBridgeStatus = {
      port: 54321,
      folder: "D:\\work\\demo",
      recentFolders: [],
      rememberFolders: true,
      permissionLevel: "autoRead",
      allowListFiles: true,
      autoStart: true,
      presets: [
        {
          name: "cargo-test",
          command: "cargo",
          args: ["test", "--manifest-path", "src-tauri/Cargo.toml", "web_bridge"],
          description: "运行 Rust 网页桥接单元测试",
        },
      ],
      tunnel: {
        mode: "tailscale",
        state: "ready",
        publicBaseUrl: "https://desktop-demo.tail.ts.net",
        detail: "Tailscale Funnel 已就绪",
        severity: null,
      },
      mcpUrl: "https://desktop-demo.tail.ts.net/mcp",
      pendingOAuth: [],
      approvedClients: [
        {
          id: "gwb_client_approved",
          name: "Gemini Approved",
          clientUri: "",
          redirectHosts: ["gemini.google.com"],
          scope: "gemini.files",
          authorizedAtMs: 1000,
          lastUsedAtMs: 2000,
          accessExpiresAtMs: Date.now() + 60_000,
          hasRefreshToken: true,
          isStatic: false,
        },
      ],
      pending: [],
      recentChanges: [],
      logs: [{ tsMs: 1000, message: "Tailscale Funnel 就绪" }],
    };

    const presetsHtml = renderToStaticMarkup(
      <WeBridge initialStatus={baseStatus} initialModal="settings" />,
    );
    expect(presetsHtml).toContain("cargo-test");

    const oauthHtml = renderToStaticMarkup(
      <WeBridge initialStatus={baseStatus} initialModal="settings" />,
    );
    expect(oauthHtml).toContain("Gemini Approved");

    const logsHtml = renderToStaticMarkup(
      <WeBridge initialStatus={baseStatus} initialModal="diagnostics" />,
    );
    expect(logsHtml).toContain("Tailscale Funnel 就绪");
    expect(logsHtml).toContain("仅看工具调用");
    expect(logsHtml).toContain("清空");
  });

  it("renders floating normal and error toasts instead of inline wb-status-msg", () => {
    const okHtml = renderToStaticMarkup(
      <WeBridge

        initialToast={{ text: "已切换为直接读写", isError: false }}
      />,
    );
    expect(okHtml).toContain("wb-toast");
    expect(okHtml).not.toContain("wb-toast-error");
    expect(okHtml).not.toContain("wb-status-msg");
    expect(okHtml).toContain("已切换为直接读写");
    expect(okHtml).toContain("关闭提示");

    const errHtml = renderToStaticMarkup(
      <WeBridge

        initialToast={{ text: "端口占用", isError: true }}
      />,
    );
    expect(errHtml).toContain("wb-toast-error");
    expect(errHtml).toContain("role=\"alert\"");
    expect(errHtml).toContain("端口占用");
  });
});

it("keeps automatic startup failures visible when no bridge is listening", () => {
  const html = renderToStaticMarkup(
    <WebBridgeDiagnosticsModal
      status={null}
      idleLogs={[]}
      localIdleLogs={[{ tsMs: 1000, message: "自动启动失败：本机端口无法绑定" }]}
      statusUnavailable={false}
      busy={false}
      copiedKey={null}
      onCopyEndpoint={() => undefined}
      onClearLogs={() => undefined}
      notice={null}
      onClose={() => undefined}
    />,
  );
  expect(html).toContain("本地桥接服务已停止");
  expect(html).toContain("[Google Studio] 自动启动失败：本机端口无法绑定");
});

it("renders shell approval cards expanded without batch-approve", () => {
  const shellPendingStatus: WebBridgeStatus = {
    webRunning: true,
    localRunning: false,
    port: 54321,
    folder: "D:\\work\\demo",
    recentFolders: [],
    rememberFolders: true,
    permissionLevel: "directReadWrite",
    shellAutoApprove: false,
    allowListFiles: true,
    autoStart: false,
    presets: [],
    tunnel: {
      mode: "tailscale",
      state: "ready",
      publicBaseUrl: "https://demo.ts.net",
      detail: null,
      severity: null,
    },
    mcpUrl: "https://demo.ts.net/mcp",
    pendingOAuth: [],
    approvedClients: [],
    pending: [
      {
        id: "gb-cmd-1",
        action: "shell",
        path: "src",
        before: null,
        after: "cargo test --lib",
        createdAtMs: 1000,
        expiresAtMs: Date.now() + 120_000,
      },
    ],
    recentChanges: [],
    logs: [],
  };

  const html = renderToStaticMarkup(<WeBridge initialStatus={shellPendingStatus} />);
  expect(html).toContain("执行命令");
  expect(html).toContain("cargo test --lib");
  expect(html).toContain("批准执行");
  expect(html).toContain("全部拒绝");
  expect(html).not.toContain("全部批准");
});

it("exposes accessible labels on permission badge and keeps loopback start clickable without folder", () => {
  const noFolderLoopback: WebBridgeStatus = {
    webRunning: false,
    localRunning: false,
    port: 54321,
    folder: "",
    localFolder: "",
    recentFolders: [],
    rememberFolders: true,
    permissionLevel: "autoRead",
    localPermissionLevel: "approval",
    allowListFiles: true,
    autoStart: false,
    presets: [],
    tunnel: {
      mode: "tailscale",
      state: "stopped",
      publicBaseUrl: null,
      detail: null,
      severity: null,
    },
    mcpUrl: null,
    pendingOAuth: [],
    approvedClients: [],
    pending: [],
    recentChanges: [],
    logs: [],
  };

  const html = renderToStaticMarkup(
    <WeBridge initialStatus={noFolderLoopback} initialPage="aistudio" />,
  );
  expect(html).toContain('aria-label="当前权限：读写审批，点击切换"');
  expect(html).toContain('title="当前权限：读写审批（点击循环切换：只读 / 读写审批 / 仅写审批 / 直接读写）"');
  expect(html).toMatch(/<button type="button" class="primary wb-btn-sm"[^>]*>启动桥接<\/button>/);
});

it("renders channel settings tabs without global settings inside the matrix settings modal", () => {
  const settingsHtml = renderToStaticMarkup(
    <MatrixSettingsDialog
      current="gemini_web"
      close={() => undefined}
      notice={null}
      run={async () => undefined}
      busy={false}
      update={async () => undefined}
    />,
  );
  expect(settingsHtml).toContain("Gemini Web");
  expect(settingsHtml).toContain("Google Studio");
  expect(settingsHtml).toContain("DeepSeek Web");
  expect(settingsHtml).toContain("GPT Chat");
  expect(settingsHtml).not.toContain("全局设置");
  expect(settingsHtml).not.toContain("浅色画布分层");
  expect(settingsHtml).not.toContain("背景主题");
});
it("renders the GPT Chat workspace, activity, and read-only Shell policy", () => {
  const snapshot: ChannelSnapshot = {
    channel_id: "gpt_chat", enabled: true, status: "ready", running: true, port: 38452, web_connection: null, workspace_path: "D:/project-gpt",
    config: { enabled: true, bind_port: 38452, workspace_path: "D:/project-gpt", follow_global_workspace: false,
      permission_level: "read_only", shell_enabled: false, shell_auto_approve: false, autostart: false, tunnel_id: "tunnel_demo_123" },
    mcp_url: "http://127.0.0.1:38452/mcp", listening_addr: "127.0.0.1:38452", active_sessions: 1, last_error: null,
    runtime_key_saved: true, runtime_key_length: 24,
    pending: [], recent_changes: [], preset_tasks: [], logs: [{ channel_id: "gpt_chat", workspace_path: "D:/project-gpt", tsMs: 1, message: "MCP 工具调用: read_files" }],
  };
  const panel = renderToStaticMarkup(<GptChannelPanel snapshot={snapshot} nowMs={0} busy={false} run={async () => {}}
    update={async () => {}} onOpenProjects={() => {}} setMessage={() => {}} />);
  expect(panel).toContain("D:/project-gpt");
  expect(panel).toContain("读写审批");
  expect(panel).toContain("自动桥接");
  expect(panel).toContain("启用Shell");
  expect(panel).toContain("工作目录");
  expect(panel).toContain("切换");
  expect(panel).toContain("GPT Chat 桥接已就绪");
  expect(panel).toContain("停止桥接");
  expect(panel).toContain("read_files");
  expect(panel).not.toContain("复制地址");
  expect(panel).not.toContain("复制访问令牌");
  expect(panel).not.toContain("复制 Tunnel ID");
  expect(panel).not.toContain("Tunnel 向导");
  expect(panel).not.toContain("38452");
  expect(panel).not.toContain("活跃会话");
  const wizard = renderToStaticMarkup(<GptTunnelWizardDialog snapshot={snapshot} busy={false} notice={null}
    run={async () => {}} update={async () => {}} copy={async () => {}} setMessage={() => {}} close={() => {}} />);
  expect(wizard).toContain("GPT Chat 接入向导");
  expect(wizard).toContain("打开 Tunnel ID 设置");
  expect(wizard).toContain("打开 Runtime API Key 设置");
  expect(wizard).toContain("打开 ChatGPT 插件设置");
  expect(wizard).toContain("打开新建插件页");
  expect(wizard).toContain("tunnel_demo_123");
  expect(wizard).toContain("本机隧道已就绪");
  expect(wizard).toContain("Session terminated");
  expect(wizard).toContain("workspace_context");
  expect(wizard).not.toContain("步骤 1 /");
  const settings = renderToStaticMarkup(<ChannelSettings channelId="gpt_chat" snapshot={snapshot} busy={false} update={async () => {}} onError={() => {}} />);
  expect(settings).toMatch(/role="radio" aria-checked="true"[^>]*>只读<\/button>/);
  expect(settings).toMatch(/<span>启用命令行<\/span><input type="checkbox" role="switch" class="wb-toggle" disabled=""\/>/);
  expect(settings).toMatch(/<span>命令行免审批<\/span><input type="checkbox" role="switch" class="wb-toggle" disabled=""\/>/);
  expect(settings).not.toContain("连接器备注");
  expect(settings).toMatch(/<details class="wb-gpt-port-details"><summary>监听端口（38452）<\/summary>/);
  const gptSettings = renderToStaticMarkup(
    <GptSettingsDialog
      snapshot={snapshot}
      surfaceTheme="default"
      onChangeSurfaceTheme={() => {}}
      allowListFiles
      wakeOnApproval
      onChangeAllowListFiles={() => {}}
      onChangeWakeOnApproval={() => {}}
      presets={[]}
      onSavePresets={() => {}}
      busy={false}
      notice={null}
      run={async () => {}}
      update={async () => {}}
      copy={async () => {}}
      setMessage={() => {}}
      onOpenGuide={() => {}}
      close={() => {}}
    />,
  );
  expect(gptSettings).toContain("设置 · GPT Chat");
  expect(gptSettings).toContain("背景主题");
  expect(gptSettings).not.toContain("浅色画布分层");
  expect(gptSettings).not.toContain("启动桥接");
  expect(gptSettings).not.toContain("停止桥接");
  expect(gptSettings).not.toContain("重启桥接");
  expect(gptSettings).toContain("启用命令行");
  expect(gptSettings).toContain("命令行免审批");
  expect(gptSettings).toContain("启动时自动连接");
  expect(gptSettings).toContain("允许列出文件名");
  expect(gptSettings).toContain("审批时自动弹窗");
  expect(gptSettings.match(/role="switch"/g)).toHaveLength(5);
  expect(gptSettings).toMatch(/<span>启用命令行<\/span><input type="checkbox" role="switch" class="wb-toggle" disabled=""\/>/);
  expect(gptSettings).toMatch(/aria-checked="true" class="wb-seg-btn selected">只读<\/button>/);
  expect(panel).toContain("当前权限：只读");
  expect(gptSettings).toContain("预设命令白名单");
  expect(gptSettings).toContain('aria-label="复制 Tunnel ID"');
  expect(gptSettings.match(/tunnel_demo_123/g)).toHaveLength(1);
  expect(gptSettings).not.toContain("本机 MCP");
  expect(gptSettings).not.toContain("复制地址");
  expect(gptSettings).not.toContain("复制访问令牌");
  expect(gptSettings).not.toContain("连接器备注");
  expect(gptSettings).not.toContain("打开 GPT Tunnel 接入向导");
  expect(gptSettings).toMatch(/<details class="wb-gpt-port-details"(?!.*open)[^>]*><summary>监听端口（38452）<\/summary>/);
});
it("renders the shell auto-approve toggle across settings pages with permission/shell gating", () => {
  const baseStatus: WebBridgeStatus = {
    webRunning: true,
    localRunning: true,
    deepseekRunning: true,
    port: 54321,
    folder: "D:\\work\\demo",
    localFolder: "D:\\work\\studio",
    deepseekFolder: "D:\\work\\deepseek",
    recentFolders: [],
    rememberFolders: true,
    permissionLevel: "directReadWrite",
    localPermissionLevel: "directReadWrite",
    deepseekPermissionLevel: "autoRead",
    shellEnabled: true,
    localShellEnabled: false,
    deepseekShellEnabled: true,
    shellAutoApprove: true,
    localShellAutoApprove: true,
    deepseekShellAutoApprove: true,
    allowListFiles: true,
    autoStart: false,
    presets: [],
    tunnel: {
      mode: "tailscale",
      state: "ready",
      publicBaseUrl: "https://demo.ts.net",
      detail: null,
      severity: null,
    },
    mcpUrl: "https://demo.ts.net/mcp",
    localMcpUrl: "http://127.0.0.1:38450/mcp",
    deepseekMcpUrl: "http://127.0.0.1:38451/mcp",
    pendingOAuth: [],
    approvedClients: [],
    pending: [],
    recentChanges: [],
    logs: [],
  };

  const webSettings = renderToStaticMarkup(
    <WeBridge initialStatus={baseStatus} initialPage="web" initialModal="settings" />,
  );
  expect(webSettings).toContain("背景主题");
  expect(webSettings).not.toContain("浅色画布分层");
  expect(webSettings).toContain("复制 MCP 地址");
  expect(webSettings).not.toContain("重启桥接");
  expect(webSettings).not.toContain("停止 Web 桥接");
  expect(webSettings.indexOf("背景主题")).toBeLessThan(webSettings.indexOf("权限模式"));
  expect(webSettings.indexOf("权限模式")).toBeLessThan(webSettings.indexOf("启用命令行"));
  expect(webSettings.indexOf("启用命令行")).toBeLessThan(webSettings.indexOf("Tailscale 连接"));
  expect(webSettings).toContain("<span>命令行免审批</span>");
  expect(webSettings).toMatch(
    /<span>命令行免审批<\/span><input type="checkbox" role="switch" class="wb-toggle" checked=""\/>/,
  );

  const studioSettings = renderToStaticMarkup(
    <WeBridge initialStatus={baseStatus} initialPage="aistudio" initialModal="settings" />,
  );
  expect(studioSettings).toContain("背景主题");
  expect(studioSettings).toContain("复制扩展连接地址");
  expect(studioSettings).toContain("复制 Bearer 口令");
  expect(studioSettings).not.toContain("重启桥接");
  expect(studioSettings.indexOf("背景主题")).toBeLessThan(studioSettings.indexOf("权限模式"));
  expect(studioSettings.indexOf("权限模式")).toBeLessThan(studioSettings.indexOf("启用命令行"));
  expect(studioSettings.indexOf("启用命令行")).toBeLessThan(studioSettings.indexOf("本机回环设置"));
  expect(studioSettings).toContain("<span>命令行免审批</span>");
  expect(studioSettings).toMatch(
    /<span>命令行免审批<\/span><input type="checkbox" role="switch" class="wb-toggle" disabled=""\/>/,
  );

  const deepseekSettings = renderToStaticMarkup(
    <WeBridge initialStatus={baseStatus} initialPage="deepseek" initialModal="settings" />,
  );
  expect(deepseekSettings).toContain("背景主题");
  expect(deepseekSettings).toContain("复制扩展连接地址");
  expect(deepseekSettings).toContain("复制 Bearer 口令");
  expect(deepseekSettings).not.toContain("重启桥接");
  expect(deepseekSettings.indexOf("背景主题")).toBeLessThan(deepseekSettings.indexOf("权限模式"));
  expect(deepseekSettings.indexOf("权限模式")).toBeLessThan(deepseekSettings.indexOf("启用命令行"));
  expect(deepseekSettings.indexOf("启用命令行")).toBeLessThan(deepseekSettings.indexOf("本机回环设置"));
  expect(deepseekSettings).toContain("<span>命令行免审批</span>");
  expect(deepseekSettings).toMatch(
    /<span>命令行免审批<\/span><input type="checkbox" role="switch" class="wb-toggle" disabled=""\/>/,
  );

  const deepseekEnabledSettings = renderToStaticMarkup(
    <WeBridge
      initialStatus={{ ...baseStatus, deepseekPermissionLevel: "directReadWrite" }}
      initialPage="deepseek"
      initialModal="settings"
    />,
  );
  expect(deepseekEnabledSettings).toMatch(
    /<span>命令行免审批<\/span><input type="checkbox" role="switch" class="wb-toggle" checked=""\/>/,
  );
});
