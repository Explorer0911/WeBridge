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
  presetTemplates,
  surfaceThemeLabels,
  shortPermissionLabels,
  splitPresetArgs,
} from "./webBridgeTypes";
import { isValidExtensionInput, normalizeExtensionInput } from "./SetupWizard";

type Props = {
  isRunning: boolean;
  page: WebBridgePage;
  webRunning: boolean;
  onRestartWeb: () => void;
  busy: boolean;
  permissionLevel: PermissionLevel;
  shellEnabled: boolean;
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

function SettingsToggle({
  label,
  checked,
  disabled,
  onChange,
}: {
  label: string;
  checked: boolean;
  disabled: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="wb-toggle-row">
      <span>{label}</span>
      <input
        type="checkbox"
        role="switch"
        className="wb-toggle"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
      />
    </label>
  );
}

export function WebBridgeSettingsModal({
  isRunning,
  page,
  webRunning,
  onRestartWeb,
  busy,
  permissionLevel,
  shellEnabled,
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
  const [presetName, setPresetName] = useState("");
  const [draftExtensionOrigin, setDraftExtensionOrigin] = useState(extensionOrigin);
  const [savingExtensionOrigin, setSavingExtensionOrigin] = useState(false);
  const normalizedDraftOrigin = normalizeExtensionInput(draftExtensionOrigin);
  const normalizedCurrentOrigin = normalizeExtensionInput(extensionOrigin);
  const invalidExtensionOrigin = !isValidExtensionInput(draftExtensionOrigin);
  const [presetCommand, setPresetCommand] = useState("");
  const [presetArgsText, setPresetArgsText] = useState("");
  const [presetDesc, setPresetDesc] = useState("");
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
        <section className="wb-setting-group">
          <div className="wb-setting-title">浅色画布分层</div>
          <div className="wb-segmented" role="radiogroup" aria-label="浅色画布分层">
            {(["default", "crystal", "alabaster"] as const).map((item) => (
              <button
                key={item}
                type="button"
                role="radio"
                aria-checked={surfaceTheme === item}
                disabled={busy}
                className={`wb-seg-btn ${surfaceTheme === item ? "selected" : ""}`}
                onClick={() => onChangeSurfaceTheme(item)}
              >
                {surfaceThemeLabels[item]}
              </button>
            ))}
          </div>
        </section>

        <section className="wb-setting-group">
          <div className="wb-setting-title">权限模式</div>
          <div className="wb-segmented" role="radiogroup" aria-label="权限模式">
            {(["approval", "autoRead", "directReadWrite"] as const).map((lvl) => (
              <button
                key={lvl}
                type="button"
                role="radio"
                aria-checked={permissionLevel === lvl}
                disabled={busy}
                className={`wb-seg-btn ${permissionLevel === lvl ? "selected" : ""}`}
                onClick={() => onChangePermission(lvl)}
              >
                {shortPermissionLabels[lvl]}
              </button>
            ))}
          </div>
        </section>

        <section className="wb-setting-group">
          <SettingsToggle label="启用命令行" checked={shellEnabled} disabled={busy} onChange={onChangeShellEnabled} />
          <SettingsToggle label="启动时自动连接" checked={autoStart} disabled={busy} onChange={onChangeAutoStart} />
          <SettingsToggle label="允许列出文件名" checked={allowListFiles} disabled={busy} onChange={onChangeAllowListFiles} />
          <SettingsToggle label="审批时自动弹窗" checked={wakeOnApproval} disabled={busy} onChange={onChangeWakeOnApproval} />
        </section>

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
            {webRunning && (
              <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={onRestartWeb}>
                重启 Web 桥接
              </button>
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
                <input type="text" style={{ flex: 1, minWidth: 0 }} value={draftExtensionOrigin} placeholder="32 位扩展 ID" aria-invalid={invalidExtensionOrigin} disabled={busy || savingExtensionOrigin} onChange={(event) => { const nextValue = event.target.value; setDraftExtensionOrigin(nextValue); onChangeExtensionOrigin(normalizeExtensionInput(nextValue)); }} />
                <button type="button" className="secondary wb-btn-sm" style={{ flexShrink: 0 }} disabled={busy || savingExtensionOrigin || invalidExtensionOrigin || normalizedDraftOrigin === normalizedCurrentOrigin} onClick={() => { setSavingExtensionOrigin(true); void (async () => { try { onChangeExtensionOrigin(normalizedDraftOrigin); await onSaveExtensionOrigin?.(normalizedDraftOrigin); } finally { setSavingExtensionOrigin(false); } })(); }}>确定</button>
              </div>
            </label>
          </div>
          {invalidLocalPort && (
            <p className="wb-field-error" role="alert">
              请输入 1–65535，或留空。
            </p>
          )}
        </section>
        )}

        <section className="wb-setting-group">
          <div className="wb-setting-title">预设命令白名单（{presets.length}）</div>
          {presets.length > 0 && (
            <div className="wb-client-list" style={{ marginBottom: 8 }}>
              {presets.map((preset) => (
                <div className="wb-client-row" key={preset.name}>
                  <div>
                    <strong>{preset.name}</strong>
                    <div className="wb-muted wb-small">
                      <code>{[preset.command, ...preset.args].join(" ")}</code>
                      {preset.description ? ` · ${preset.description}` : ""}
                    </div>
                  </div>
                  <button
                    className="secondary wb-mini-btn"
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      onSavePresets(
                        presets.filter(
                          (item) => item.name.toLowerCase() !== preset.name.toLowerCase(),
                        ),
                      )
                    }
                  >
                    删除
                  </button>
                </div>
              ))}
            </div>
          )}

          <div className="wb-recent-row" style={{ marginTop: 0, marginBottom: 8 }}>
            {presetTemplates.map((tpl) => {
              const exists = presets.some(
                (item) => item.name.toLowerCase() === tpl.name.toLowerCase(),
              );
              return (
                <button
                  key={tpl.name}
                  type="button"
                  className="wb-recent-chip"
                  disabled={busy || exists}
                  title={[tpl.command, ...tpl.args].join(" ")}
                  onClick={() => onSavePresets([...presets, tpl])}
                >
                  + {tpl.name}
                </button>
              );
            })}
          </div>

          <div className="wb-preset-grid">
            <input
              type="text"
              value={presetName}
              placeholder="预设名称（如 unit-test）"
              onChange={(event) => setPresetName(event.target.value)}
            />
            <input
              type="text"
              value={presetCommand}
              placeholder="可执行程序（如 cargo / npm）"
              onChange={(event) => setPresetCommand(event.target.value)}
            />
            <input
              type="text"
              value={presetArgsText}
              placeholder="参数（空格分隔）"
              onChange={(event) => setPresetArgsText(event.target.value)}
            />
            <input
              type="text"
              value={presetDesc}
              placeholder="说明（可选）"
              onChange={(event) => setPresetDesc(event.target.value)}
            />
            <div className="wb-preset-grid-actions">
              <button
                className="secondary wb-btn-sm"
                type="button"
                disabled={busy || !presetName.trim() || !presetCommand.trim()}
                onClick={() => {
                  const nextItem: PresetCommand = {
                    name: presetName.trim(),
                    command: presetCommand.trim(),
                    args: splitPresetArgs(presetArgsText),
                    description: presetDesc.trim(),
                  };
                  onSavePresets([...presets, nextItem]);
                  setPresetName("");
                  setPresetCommand("");
                  setPresetArgsText("");
                  setPresetDesc("");
                }}
              >
                添加预设
              </button>
            </div>
          </div>
        </section>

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
