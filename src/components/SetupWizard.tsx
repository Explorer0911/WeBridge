import { useState, type ReactNode } from "react";
import { ChannelPageIcon } from "./BrandIcons";
import { ReadinessCheck, type Readiness } from "./ReadinessCheck";
import { WizardFrame } from "./WizardFrame";
import {
  bridgeChannelNames, shortPermissionLabels, type BridgeChannel, type LoopbackGuideStatus,
  type PermissionLevel, type SavedConfig, type StaticClientCreds, type TunnelSnapshot,
} from "./webBridgeTypes";

export type GuideLink = "geminiConnectors" | "tailscaleDnsConsole" | "googleStudio" | "deepseek";

export function needsSetupWizard(config: SavedConfig) {
  return !config.onboardingCompleted && ![
    config.folder, config.localFolder, config.deepseekFolder, ...(config.recentFolders ?? []),
  ].some((folder) => folder?.trim());
}

const channelChoices = [
  { channel: "web", page: "web", description: "需要 Tailscale 登录和 Gemini 网页端关联应用权限" },
  { channel: "local", page: "aistudio", description: "本机直连，需要浏览器 MCP 扩展" },
  { channel: "deepSeek", page: "deepseek", description: "独立本机端口，需要支持 MCP 的扩展" },
] as const;

const CHROME_ID_RE = /^[a-p]{32}$/;
const MOZ_ID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const EXTENSION_ORIGIN_RE =
  /^(chrome-extension:\/\/[a-p]{32}|moz-extension:\/\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/;

export function normalizeExtensionInput(raw: string): string {
  const value = raw.trim().replace(/\/+$/, "");
  if (!value) return "";
  if (CHROME_ID_RE.test(value)) return `chrome-extension://${value}`;
  if (MOZ_ID_RE.test(value)) return `moz-extension://${value}`;
  return value;
}

export function isValidExtensionInput(raw: string): boolean {
  const normalized = normalizeExtensionInput(raw);
  return !normalized || EXTENSION_ORIGIN_RE.test(normalized);
}

const permissionDescriptions: Record<PermissionLevel, string> = {
  readOnly: "允许读取工作区文件。",
  approval: "读写都要确认",
  autoRead: "仅写需确认",
  directReadWrite: "读写直接执行",
};

type Props = {
  step: number;
  channel: BridgeChannel;
  folder: string;
  permission: PermissionLevel;
  shellEnabled?: boolean;
  shellAutoApprove?: boolean;
  port: string;
  invalidPort: boolean;
  tunnel: TunnelSnapshot | null;
  url: string | null;
  running: boolean;
  extensionOrigin?: string;
  oauthReady: boolean;
  oauthApprovals: ReactNode;
  loopbackGuide?: LoopbackGuideStatus | null;
  staticCreds: StaticClientCreds | null;
  busy: boolean;
  notice?: { text: string; isError: boolean } | null;
  onStep: (step: number) => void;
  onChooseChannel: (channel: BridgeChannel) => void;
  onChooseGpt?: () => void;
  onChooseFolder: () => void;
  onPermission: (permission: PermissionLevel) => void;
  onToggleShellEnabled?: (enabled: boolean) => void;
  onToggleShellAutoApprove?: (enabled: boolean) => void;
  onPort: (port: string) => void;
  onChangeExtensionOrigin?: (origin: string) => void;
  onApplyExtensionOrigin?: (origin: string) => void;
  onStart: () => void;
  onRetry: () => void;
  onFinish: () => void;
  onGuideLink: (target: GuideLink) => void;
  onLogin: (url: string) => void;
  onCopy: (text: string) => void;
  onCopyConnection: (tokenOnly: boolean) => void;
  onTrustExtension: (origin: string) => void;
  onCreateStaticClient: (redirectUri: string) => void;
  onReauthorizeConnector?: () => void;
};

function GuideValue({ label, value, onCopy }: { label: string; value: string; onCopy?: () => void }) {
  return (
    <div className="wb-guide-value">
      <span>{label}</span>
      <code>{value}</code>
      {onCopy && <button type="button" className="secondary wb-btn-sm" aria-label={"复制" + label} onClick={onCopy}>复制</button>}
    </div>
  );
}

export function SetupWizard(props: Props) {
  const { channel, step, url, tunnel, busy, oauthReady, loopbackGuide } = props;
  const web = channel === "web";
  const total = web ? 5 : 4;
  const title = step === 1 ? "选择要接入的 AI" : step === 2 ? "工作目录与权限"
    : step === total ? "连通性检查" : web && step === 3 ? "登录并连接 Tailscale"
      : web ? "在 Gemini 设置关联应用" : "连接浏览器扩展";
  const ready = props.running && Boolean(url) && (!web || tunnel?.state === "ready");
  const tunnelStatus: Readiness = ready ? "ready" : tunnel?.state === "error" ? "error"
    : tunnel?.state === "needs_login" ? "action_needed" : props.running ? "checking" : "pending";
  const [redirectUri, setRedirectUri] = useState("");
  const [confirmOrigin, setConfirmOrigin] = useState<string | null>(null);
  const invalidExtensionOrigin = !isValidExtensionInput(props.extensionOrigin ?? "");
  const login = tunnel?.state === "needs_login" ? tunnel.authUrl : null;
  const rejected = loopbackGuide?.rejectedOrigin;
  const requiresRetry = !props.running || (web && tunnel?.state === "error");
  const retry = <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={props.onRetry}>重试连接</button>;

  const primary = step === 2
    ? <button type="button" className="primary" disabled={busy || !props.folder.trim() || props.invalidPort} onClick={props.onStart}>{web ? "启动并连接" : "启动本机直连"}</button>
    : step === total
      ? <button type="button" className="primary" disabled={busy || !ready || !props.folder.trim()} onClick={props.onFinish}>
          {web && !oauthReady ? "先进入主界面，稍后授权" : "进入主界面"}
        </button>
      : <button type="button" className="primary" disabled={busy || (step > 2 && !ready)} onClick={() => props.onStep(step + 1)}>{step + 1 === total ? "继续检查" : "继续"}</button>;

  return (
    <WizardFrame
      step={step} totalSteps={total} title={title} onSkip={busy ? undefined : props.onFinish}
      channelBadge={step > 1 ? <span className="wb-guide-channel-label">{bridgeChannelNames[channel]}</span> : undefined}
      footer={<>
        {step > 1 && <button type="button" className="secondary" disabled={busy} onClick={() => props.onStep(step - 1)}>返回</button>}
        {primary}
      </>}
    >
      {props.notice && <p className={props.notice.isError ? "wb-modal-notice error" : "wb-modal-notice"} role={props.notice.isError ? "alert" : "status"}>{props.notice.text}</p>}
      {step === 1 && (
        <div className="wb-guide-options" role="group" aria-label="接入通道">
          {channelChoices.map((choice) => (
            <button type="button" className="wb-guide-choice" aria-pressed={choice.channel === channel}
              key={choice.channel} onClick={() => props.onChooseChannel(choice.channel)}>
              <ChannelPageIcon page={choice.page} connected />
              <span><strong>{bridgeChannelNames[choice.channel]}</strong><small>{choice.description}</small></span>
            </button>
          ))}
          {props.onChooseGpt && <button type="button" className="wb-guide-choice" onClick={props.onChooseGpt}>
            <ChannelPageIcon page="gpt" connected />
            <span><strong>GPT Chat</strong><small>使用 OpenAI Secure MCP Tunnel 接入本机工作区</small></span>
          </button>}
        </div>
      )}
      {step === 2 && (
        <>
          <div className="wb-guide-value">
            <span>工作目录</span><code title={props.folder}>{props.folder || "尚未选择"}</code>
            <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={props.onChooseFolder}>选择项目文件夹</button>
          </div>
          <div className="wb-guide-options" role="group" aria-label="权限模式">
            {(["approval", "autoRead", "directReadWrite"] as const).map((mode) => (
              <button type="button" className="wb-guide-choice" disabled={busy} aria-pressed={props.permission === mode}
                key={mode} onClick={() => props.onPermission(mode)}>
                <span><strong>{shortPermissionLabels[mode]}</strong><small>{permissionDescriptions[mode]}</small></span>
              </button>
            ))}
          </div>
          {props.onToggleShellEnabled && (
            <label className="wb-toggle-row wb-shell-approval-box">
              <span>启用命令行</span>
              <input
                type="checkbox"
                role="switch"
                className="wb-toggle"
                checked={props.shellEnabled ?? true}
                disabled={busy}
                onChange={(event) => props.onToggleShellEnabled?.(event.target.checked)}
              />
            </label>
          )}
          {props.onToggleShellAutoApprove && (
            <label
              className="wb-toggle-row wb-shell-approval-box"
              title={(props.shellEnabled ?? true) && props.permission === "directReadWrite" ? undefined : "仅在「直接读写」权限且启用命令行时可用"}
            >
              <span>命令行免审批</span>
              <input
                type="checkbox"
                role="switch"
                className="wb-toggle"
                checked={Boolean((props.shellEnabled ?? true) && props.permission === "directReadWrite" && props.shellAutoApprove)}
                disabled={busy || !(props.shellEnabled ?? true) || props.permission !== "directReadWrite"}
                onChange={(event) => props.onToggleShellAutoApprove?.(event.target.checked)}
              />
            </label>
          )}
          {!web && <details>
            <summary>本机端口</summary>
            <label className="field">本机端口
              <input value={props.port} inputMode="numeric" aria-invalid={props.invalidPort} disabled={busy}
                placeholder={channel === "local" ? "38450" : "38451"} onChange={(event) => props.onPort(event.target.value)} />
            </label>
            {props.invalidPort && <p role="alert">请输入 1–65535，或留空自动分配。</p>}
          </details>}
        </>
      )}
      {web && step === 3 && (
        <>
          <ReadinessCheck label="Tailscale 公网隧道" status={tunnelStatus} action={requiresRetry ? retry : undefined} />
          {tunnel?.detail && <p>{tunnel.detail}</p>}
          {login && <div className="inline-actions">
            <button type="button" className="primary" disabled={busy} onClick={() => props.onLogin(login)}>打开浏览器登录 Tailscale</button>
            <button type="button" className="secondary" onClick={() => props.onCopy(login)}>复制登录链接</button>
          </div>}
          {ready && <GuideValue label="公网 MCP 地址" value={url!} onCopy={() => props.onCopy(url!)} />}
          <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={() => props.onGuideLink("tailscaleDnsConsole")}>
            打开 Tailscale 控制台
          </button>
          <p>如果无法取得公网地址，请检查 Tailnet 的 MagicDNS、HTTPS 和节点的 Funnel 权限。</p>
        </>
      )}
      {web && step === 4 && (
        <>
          {!ready && <ReadinessCheck label="Tailscale 公网隧道" status={tunnelStatus}
            action={<button type="button" className="secondary wb-btn-sm" onClick={() => props.onStep(3)}>查看连接状态</button>} />}
          <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={() => props.onGuideLink("geminiConnectors")}>打开 Gemini 关联应用设置</button>
          <p>添加关联应用时，仅需复制下方 MCP 地址填入 Gemini 即可；若关联应用未连上或需重新授权，点击“重新连接 / 重新授权”触发授权后在桌面核对授权码并批准即可，无需删除重建。</p>
          {url && <GuideValue label="MCP 地址" value={url} onCopy={() => props.onCopy(url)} />}
          <div className="inline-actions">
            {props.onReauthorizeConnector && (
              <button
                type="button"
                className="secondary wb-btn-sm"
                disabled={busy}
                onClick={props.onReauthorizeConnector}
              >
                重新连接 / 重新授权
              </button>
            )}
          </div>
          <details>
            <summary>可选参数与静态 OAuth 凭据（如需自定义名称或手动凭据）</summary>
            <GuideValue label="应用名称" value="WeBridge" onCopy={() => props.onCopy("WeBridge")} />
            <GuideValue label="认证方式" value="OAuth 2.1" onCopy={() => props.onCopy("OAuth 2.1")} />
            <label className="field">Gemini 提供的回调地址
              <input type="url" value={redirectUri} onChange={(event) => setRedirectUri(event.target.value)} />
            </label>
            <button type="button" className="secondary wb-btn-sm" disabled={busy || !ready || !redirectUri.trim()}
              onClick={() => props.onCreateStaticClient(redirectUri.trim())}>生成凭据</button>
            {props.staticCreds && <>
              <GuideValue label="Client ID" value={props.staticCreds.clientId} onCopy={() => props.onCopy(props.staticCreds!.clientId)} />
              <GuideValue label="Client Secret" value="••••••••" onCopy={() => props.onCopy(props.staticCreds!.clientSecret)} />
            </>}
          </details>
          <ReadinessCheck label="Gemini 网页端授权" status={oauthReady ? "ready" : "action_needed"} />
          {!oauthReady && props.onReauthorizeConnector && (
            <p className="wb-muted wb-small">尚未检测到已批准的 Gemini Web 关联应用授权；可在 Gemini 中对现有连接触发重新连接并在桌面端确认，无需删除重建。</p>
          )}
          {props.oauthApprovals}
        </>
      )}
      {!web && step === 3 && (
        <>
          <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={() => props.onGuideLink(channel === "local" ? "googleStudio" : "deepseek")}>
            打开 {bridgeChannelNames[channel]}
          </button>
          {url ? <>
            <GuideValue label="协议类型" value="Streamable HTTP" onCopy={() => props.onCopy("Streamable HTTP")} />
            <GuideValue label="扩展连接地址" value="含访问口令" onCopy={() => props.onCopyConnection(false)} />
            <details>
              <summary>手动填写地址和口令</summary>
              <GuideValue label="MCP 地址" value={url} onCopy={() => props.onCopy(url)} />
              <GuideValue label="Bearer 口令" value="••••••••" onCopy={() => props.onCopyConnection(true)} />
            </details>
          </> : retry}
          {props.onChangeExtensionOrigin && (
            <div className="wb-guide-value">
              <span>扩展 ID</span>
              <input
                type="text"
                style={{ flex: 1, minWidth: 0, background: "#fff" }}
                value={props.extensionOrigin ?? ""}
                placeholder="32 位扩展 ID"
                aria-invalid={invalidExtensionOrigin}
                disabled={busy}
                onChange={(event) => props.onChangeExtensionOrigin?.(event.target.value)}
              />
              {props.onApplyExtensionOrigin && (
                <button
                  type="button"
                  className="secondary wb-btn-sm"
                  disabled={busy || invalidExtensionOrigin}
                  onClick={() => props.onApplyExtensionOrigin?.(props.extensionOrigin ?? "")}
                >
                  确定
                </button>
              )}
            </div>
          )}
          {invalidExtensionOrigin && (
            <p className="wb-field-error" role="alert">
              扩展 ID 格式无效
            </p>
          )}
          {rejected && (
            <div className="wb-notice-banner">
              <span>扩展来源被拦截 <code>{rejected}</code></span>
              {confirmOrigin === rejected ? <>
                <span>请核对浏览器扩展 ID，再确认信任。</span>
                <button type="button" className="primary wb-btn-sm" disabled={busy}
                  onClick={() => { setConfirmOrigin(null); props.onTrustExtension(rejected); }}>确认信任并重连</button>
                <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={() => setConfirmOrigin(null)}>取消</button>
              </> : <button type="button" className="secondary wb-btn-sm" disabled={busy}
                onClick={() => setConfirmOrigin(rejected)}>信任该扩展并重连</button>}
            </div>
          )}
        </>
      )}
      {step === total && (
        <>
          <ReadinessCheck label="工作区与编码服务" status={props.folder.trim() && props.running ? "ready" : "pending"} />
          {web ? <>
            <ReadinessCheck label="Tailscale 公网隧道" status={tunnelStatus} action={requiresRetry ? retry : undefined} />
            <ReadinessCheck label="Gemini 网页端授权" status={oauthReady ? "ready" : "action_needed"}
              action={!oauthReady && <button type="button" className="secondary wb-btn-sm" onClick={() => props.onStep(4)}>返回授权</button>} />
            {props.oauthApprovals}
          </> : <>
            <ReadinessCheck label={url ? "本机回环监听 · " + new URL(url).host : "本机回环监听"}
              status={ready ? "ready" : "pending"} action={!ready ? retry : undefined} />
            <ReadinessCheck label="收到首次扩展请求（可选）" status={loopbackGuide?.receivedRequest ? "ready" : "pending"} />
          </>}
          <p>连接后，可以让 {bridgeChannelNames[channel]} 读取当前目录里的一个文件。</p>
        </>
      )}
    </WizardFrame>
  );
}
