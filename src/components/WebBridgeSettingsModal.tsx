import { ThemeSection, PolicySection, PresetCommandsSection } from "./ChannelSettingsSections";
import { WebBridgeDialog, type WebBridgeNotice } from "./WebBridgeDialog";
import { useState } from "react";
import {
  type ApprovedClient,
  type PermissionLevel,
  type PresetCommand,
  type StaticClientCreds,
  type SurfaceTheme,
  type TailscaleEngine,
  type WebBridgePage,
  bridgeChannelForPage,
  bridgeChannelNames,
} from "./webBridgeTypes";
import { isValidExtensionInput, normalizeExtensionInput } from "./SetupWizard";

type Props = {
  isRunning: boolean;
  page: WebBridgePage;
  webRunning: boolean;
  endpointUrl?: string | null;
  copiedKey?: string | null;
  onCopyEndpoint?: (tokenOnly?: boolean) => void;
  busy: boolean;
  permissionLevel: PermissionLevel;
  shellEnabled: boolean;
  shellAutoApprove: boolean;
  allowListFiles: boolean;
  wakeOnApproval: boolean;
  autoStart: boolean;
  surfaceTheme: SurfaceTheme;
  onChangeSurfaceTheme: (theme: SurfaceTheme) => void;
  tailscaleEngine: TailscaleEngine;
  tailscaleHostname: string;
  invalidHostname: boolean;
  tailscaleAuthKey: string;
  localPort: string;
  invalidLocalPort: boolean;
  extensionOrigin: string;
  presets: PresetCommand[];
  approvedClients: ApprovedClient[];
  staticCreds: StaticClientCreds | null;
  onChangePermission: (level: PermissionLevel) => void;
  onChangeShellEnabled: (enabled: boolean) => void;
  onChangeShellAutoApprove: (enabled: boolean) => void;
  onChangeAllowListFiles: (enabled: boolean) => void;
  onChangeWakeOnApproval: (enabled: boolean) => void;
  onChangeAutoStart: (enabled: boolean) => void;
  onChangeTailscaleEngine: (engine: TailscaleEngine) => void;
  onChangeTailscaleHostname: (value: string) => void;
  onChangeTailscaleAuthKey: (value: string) => void;
  onResetTailscale: () => void;
  onReauthorizeTailscale: () => void;
  onChangeLocalPort: (value: string) => void;
  onChangeExtensionOrigin: (value: string) => void;
  onSaveExtensionOrigin?: (value: string) => Promise<void> | void;
  onSavePresets: (next: PresetCommand[]) => void;
  onRevokeOAuth: (clientId: string | null) => void;
  onCreateStaticClient: (name: string, redirectUri: string) => void;
  notice: WebBridgeNotice;
  onClose: () => void;
};

export function WebBridgeSettingsModal({
  isRunning,
  page,
  webRunning,
  endpointUrl = null,
  copiedKey = null,
  onCopyEndpoint,
  busy,
  permissionLevel,
  shellEnabled,
  shellAutoApprove,
  allowListFiles,
  wakeOnApproval,
  autoStart,
  surfaceTheme,
  onChangeSurfaceTheme,
  tailscaleEngine,
  tailscaleHostname,
  invalidHostname,
  tailscaleAuthKey,
  localPort,
  invalidLocalPort,
  extensionOrigin,
  presets,
  approvedClients,
  staticCreds,
  onChangePermission,
  onChangeShellEnabled,
  onChangeShellAutoApprove,
  onChangeAllowListFiles,
  onChangeWakeOnApproval,
  onChangeAutoStart,
  onChangeTailscaleEngine,
  onChangeTailscaleHostname,
  onChangeTailscaleAuthKey,
  onResetTailscale,
  onReauthorizeTailscale,
  onChangeLocalPort,
  onChangeExtensionOrigin,
  onSaveExtensionOrigin,
  onSavePresets,
  onRevokeOAuth,
  onCreateStaticClient,
  notice,
  onClose,
}: Props) {
  const [confirmReset, setConfirmReset] = useState(false);
  const [draftExtensionOrigin, setDraftExtensionOrigin] = useState(extensionOrigin);
  const [savingExtensionOrigin, setSavingExtensionOrigin] = useState(false);
  const normalizedDraftOrigin = normalizeExtensionInput(draftExtensionOrigin);
  const normalizedCurrentOrigin = normalizeExtensionInput(extensionOrigin);
  const invalidExtensionOrigin = !isValidExtensionInput(draftExtensionOrigin);
  const [staticName, setStaticName] = useState("Gemini Developer Mode");
  const [staticRedirect, setStaticRedirect] = useState("");

  const defaultLoopbackPort = page === "deepseek" ? 38451 : 38450;
  const channelName = bridgeChannelNames[bridgeChannelForPage[page]];
  const channelLabel = channelName + (page === "web" ? "" : " 本机直连");

  return (
    <WebBridgeDialog
      title={`设置 · ${channelLabel}`}
      titleId="wb-settings-title"
      notice={notice}
      onClose={onClose}
    >
        <ThemeSection theme={surfaceTheme} busy={busy} onChange={onChangeSurfaceTheme} />
        <PolicySection permission={permissionLevel} shellEnabled={shellEnabled} shellAutoApprove={shellAutoApprove} autoStart={autoStart}
          busy={busy} onPermission={onChangePermission} onShell={onChangeShellEnabled} onShellAutoApprove={onChangeShellAutoApprove} onAutoStart={onChangeAutoStart}
          shared={{ allowListFiles, wakeOnApproval, onAllowListFiles: onChangeAllowListFiles, onWakeOnApproval: onChangeWakeOnApproval }} />
        {page === "web" ? (
        <section className="wb-setting-group">
          <div className="wb-setting-title">Tailscale 连接</div>
          <div className="wb-tailscale-config">
            <div className="wb-folder-row">
              <label className="field" style={{ margin: 0, flex: 1 }}>
                <span>引擎</span>
                <select
                  value={tailscaleEngine}
                  disabled={busy}
                  onChange={(event) => {
                    onChangeTailscaleEngine(event.target.value as TailscaleEngine);
                    setConfirmReset(false);
                  }}
                >
                  <option value="embedded">内置</option>
                  <option value="system">系统</option>
                </select>
              </label>
              {tailscaleEngine === "embedded" && (
                <label className="field" style={{ margin: 0, flex: 1 }}>
                  <span>节点名称</span>
                  <input
                    type="text"
                    value={tailscaleHostname}
                    maxLength={63}
                    disabled={busy}
                    aria-invalid={invalidHostname}
                    onChange={(event) => onChangeTailscaleHostname(event.target.value)}
                  />
                </label>
              )}
            </div>

            {tailscaleEngine === "embedded" && (
              <>
                {invalidHostname && (
                  <p className="wb-field-error" role="alert">节点名仅可含字母、数字和连字符，首尾不能是连字符。</p>
                )}
                <details>
                  <summary>Auth Key</summary>
                  <label className="field" style={{ margin: "8px 0 0" }}>
                    <span>Auth Key（可选）</span>
                    <input
                      value={tailscaleAuthKey}
                      type="password"
                      autoComplete="off"
                      maxLength={512}
                      disabled={busy}
                      onChange={(event) => onChangeTailscaleAuthKey(event.target.value)}
                    />
                  </label>
                </details>
                {confirmReset ? (
                  <div className="wb-folder-row wb-tailscale-reset">
                    <span>
                      重置会移除本机节点身份，下次启动需重新登录。{isRunning && "当前桥接将先停止。"}
                    </span>
                    <button
                      type="button"
                      className="secondary service-stop wb-btn-sm"
                      disabled={busy}
                      onClick={() => {
                        setConfirmReset(false);
                        onResetTailscale();
                      }}
                    >
                      确认重置
                    </button>
                    <button
                      type="button"
                      className="secondary wb-btn-sm"
                      disabled={busy}
                      onClick={() => setConfirmReset(false)}
                    >
                      取消
                    </button>
                  </div>
                ) : (
                  <div className="inline-actions">
                    <button
                      type="button"
                      className="secondary wb-btn-sm"
                      disabled={busy || invalidHostname}
                      onClick={() => { setConfirmReset(false); onReauthorizeTailscale(); }}
                    >
                      重新授权
                    </button>
                    <button
                      type="button"
                      className="secondary wb-btn-sm"
                      disabled={busy}
                      onClick={() => setConfirmReset(true)}
                    >
                      重置 Tailscale 登录
                    </button>
                  </div>
                )}
              </>
            )}
            {isRunning && endpointUrl && onCopyEndpoint && (
              <div className="wb-gpt-copy-row">
                <span className="wb-gpt-copy-label">MCP 地址</span>
                <code className="wb-gpt-copy-value">{endpointUrl}</code>
                <button
                  type="button"
                  className="secondary wb-btn-sm"
                  disabled={busy}
                  onClick={() => onCopyEndpoint(false)}
                >
                  {copiedKey === `settings-${page}-url` ? "已复制地址" : "复制 MCP 地址"}
                </button>
              </div>
            )}
          </div>
        </section>
        ) : (
        <section className="wb-setting-group">
          <div className="wb-setting-title">{channelName} 本机回环设置</div>
          <div className="wb-folder-row" style={{ alignItems: "flex-end" }}>
            <label className="field" style={{ margin: 0, flex: "0 0 112px" }}>
              <span>本机端口</span>
              <input
                type="text"
                inputMode="numeric"
                value={localPort}
                placeholder={String(defaultLoopbackPort)}
                aria-invalid={invalidLocalPort}
                disabled={busy}
                onChange={(event) => onChangeLocalPort(event.target.value)}
              />
            </label>
            <label className="field" style={{ margin: 0, flex: 1, minWidth: 0 }}>
              <span>扩展 ID</span>
              <div className="inline-actions" style={{ alignItems: "center" }}>
                <input type="text" style={{ flex: 1, minWidth: 0 }} value={draftExtensionOrigin} placeholder="32 位扩展 ID" aria-invalid={invalidExtensionOrigin} disabled={busy || savingExtensionOrigin} onChange={(event) => { const nextValue = event.target.value; setDraftExtensionOrigin(nextValue); }} />
                <button type="button" className="secondary wb-btn-sm" style={{ flexShrink: 0 }} disabled={busy || savingExtensionOrigin || invalidExtensionOrigin || normalizedDraftOrigin === normalizedCurrentOrigin} onClick={() => { setSavingExtensionOrigin(true); void (async () => { try { if (onSaveExtensionOrigin) await onSaveExtensionOrigin(normalizedDraftOrigin); else onChangeExtensionOrigin(normalizedDraftOrigin); } finally { setSavingExtensionOrigin(false); } })(); }}>确定</button>
              </div>
            </label>
          </div>
          {invalidLocalPort && (
            <p className="wb-field-error" role="alert">
              请输入 1–65535，或留空。
            </p>
          )}
          {isRunning && endpointUrl && onCopyEndpoint && (
            <div className="wb-gpt-copy-row" style={{ marginTop: 8 }}>
              <span className="wb-gpt-copy-label">回环地址</span>
              <code className="wb-gpt-copy-value">{endpointUrl}</code>
              <div className="inline-actions">
                <button
                  type="button"
                  className="secondary wb-btn-sm"
                  disabled={busy}
                  onClick={() => onCopyEndpoint(false)}
                >
                  {copiedKey === `settings-${page}-url` ? "已复制地址" : "复制扩展连接地址"}
                </button>
                <button
                  type="button"
                  className="secondary wb-btn-sm"
                  disabled={busy}
                  onClick={() => onCopyEndpoint(true)}
                >
                  {copiedKey === `settings-${page}-token` ? "已复制口令" : "复制 Bearer 口令"}
                </button>
              </div>
            </div>
          )}
        </section>
        )}

        <PresetCommandsSection
          presets={presets}
          busy={busy}
          onSavePresets={onSavePresets}
        />

        {page === "web" && (
          <section className="wb-setting-group">
            <div className="wb-setting-title">
              OAuth 已授权应用与静态凭据（{approvedClients.length}）
            </div>
            {!webRunning ? (
              <p className="settings-status">Web 桥接未启动</p>
            ) : (
              <>
                {approvedClients.length > 0 && (
                  <div className="wb-client-list" style={{ marginBottom: 10 }}>
                    {approvedClients.map((client) => (
                      <div className="wb-client-row" key={client.id}>
                        <div>
                          <strong>{client.name}</strong>
                          <div className="wb-muted wb-small">
                            {client.redirectHosts.join(", ")} · {client.scope}
                          </div>
                        </div>
                        <button
                          className="secondary wb-mini-btn"
                          type="button"
                          disabled={busy}
                          onClick={() => onRevokeOAuth(client.id)}
                        >
                          撤销
                        </button>
                      </div>
                    ))}
                    <div className="inline-actions">
                      <button
                        className="secondary service-stop wb-mini-btn"
                        type="button"
                        disabled={busy}
                        onClick={() => onRevokeOAuth(null)}
                      >
                        撤销全部授权
                      </button>
                    </div>
                  </div>
                )}

                <div
                  className="wb-static-box"
                  style={approvedClients.length === 0 ? { borderTop: 0, paddingTop: 0 } : undefined}
                >
                  <div className="wb-static-grid">
                    <input
                      type="text"
                      value={staticName}
                      placeholder="应用名称"
                      onChange={(event) => setStaticName(event.target.value)}
                    />
                    <input
                      type="text"
                      value={staticRedirect}
                      placeholder="回调地址（例如 https://...）"
                      onChange={(event) => setStaticRedirect(event.target.value)}
                    />
                    <button
                      className="secondary wb-btn-sm"
                      type="button"
                      disabled={busy || !staticRedirect.trim()}
                      onClick={() => onCreateStaticClient(staticName, staticRedirect)}
                    >
                      生成静态凭据
                    </button>
                  </div>
                  {staticCreds && (
                    <div className="wb-static-result">
                      <div>
                        Client ID: <code>{staticCreds.clientId}</code>
                      </div>
                      <div>
                        Client Secret: <code>{staticCreds.clientSecret}</code>
                      </div>
                    </div>
                  )}
                </div>
              </>
            )}
          </section>
        )}
    </WebBridgeDialog>
  );
}
