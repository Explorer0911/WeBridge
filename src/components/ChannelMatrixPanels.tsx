import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import { useGptCredentials } from "../hooks/useGptCredentials";
import { connectionEvidenceLabel } from "./connectionDiagnostics";
import { channelIds, channelNames, type ChannelConfig, type ChannelDefaults, type ChannelId, type ChannelMatrix, type ChannelSnapshot } from "../hooks/useChannelMatrix";
import { ChannelStatusBar } from "./ChannelStatusBar";
import { ChannelWorkspaceBar } from "./ChannelWorkspaceBar";
import { permissionFromChannel, permissionToChannel, setChannelEnabled } from "../hooks/channelActions";
import { PresetCommandsSection, ThemeSection, PolicySection, SettingsToggle } from "./ChannelSettingsSections";
import { ActivityFeedSection, ApprovalsAndTasksSection, type ActivityFeedEntry } from "./WeBridgeActivityAndApprovals";
import { WebBridgeDialog, type WebBridgeNotice } from "./WebBridgeDialog";
import {
  formatLogTime,
  isToolCallLog,
  type PresetCommand,
  type SurfaceTheme,
} from "./webBridgeTypes";

type Run = (operation: () => Promise<unknown>) => Promise<void>;

async function chooseFolder() {
  return invoke<string | null>("gemini_web_choose_folder");
}

export function ChannelSettings({ channelId, snapshot, defaults, busy, update, onError, sections = "all" }: {
  channelId: ChannelId;
  snapshot?: ChannelSnapshot;
  defaults?: ChannelDefaults;
  busy: boolean;
  update: (patch: Partial<ChannelConfig>) => Promise<void>;
  onError: (error: unknown) => void;
  sections?: "all" | "policy" | "bridge";
}) {
  const config = snapshot?.config;
  if (!config) return sections === "bridge" ? null : <p className="wb-muted">正在读取通道设置…</p>;
  const showPolicy = sections === "all" || sections === "policy";
  const showBridge = sections === "all" || sections === "bridge";
  return (
    <div className="wb-matrix-settings">
      {showPolicy && <PolicySection permission={permissionFromChannel[config.permission_level]} shellEnabled={config.shell_enabled}
        shellAutoApprove={config.shell_auto_approve} autoStart={config.autostart} busy={busy}
        onPermission={(value) => void update({ permission_level: permissionToChannel[value] })}
        onShell={(value) => void update({ shell_enabled: value })} onShellAutoApprove={(value) => void update({ shell_auto_approve: value })}
        onAutoStart={(value) => void update({ autostart: value })} />}
      {showBridge && (
        <>
          <section className="wb-setting-group">
            <div className="wb-setting-title">工作目录</div>
            <p className="wb-matrix-address">{snapshot.workspace_path ?? "尚未设置通道目录"}</p>
            <div className="wb-matrix-controls">
              <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={() => void runFolderPicker(update, onError)}>选择目录</button>
              {!!defaults?.recent_folders.length && (
                <select aria-label="通道最近目录" disabled={busy} value="" onChange={(event) => void update({ follow_global_workspace: false, workspace_path: event.target.value })}>
                  <option value="" disabled>最近目录</option>
                  {defaults.recent_folders.map((folder) => <option key={folder} value={folder}>{folder}</option>)}
                </select>
              )}
            </div>
          </section>

          <section className="wb-setting-group">
            <div className="wb-setting-title">连接与端口</div>
            {channelId === "gpt_chat" ? (
              <details className="wb-gpt-port-details">
                <summary>监听端口（{config.bind_port ?? "自动分配"}）</summary>
                <form className="wb-matrix-inline-form" key={config.bind_port} onSubmit={(event) => {
                  event.preventDefault();
                  const value = String(new FormData(event.currentTarget).get("port") ?? "");
                  void update({ bind_port: value ? Number(value) : null });
                }}>
                  <span className="wb-matrix-inline-label">监听端口</span>
                  <input name="port" aria-label="监听端口" type="number" defaultValue={config.bind_port ?? ""} placeholder="自动分配" min={0} max={65535} disabled={busy} />
                  <button type="submit" className="secondary wb-btn-sm" disabled={busy}>保存端口</button>
                </form>
              </details>
            ) : (
              <form className="wb-matrix-inline-form" key={config.bind_port} onSubmit={(event) => {
                event.preventDefault();
                const value = String(new FormData(event.currentTarget).get("port") ?? "");
                void update({ bind_port: value ? Number(value) : null });
              }}>
                <span className="wb-matrix-inline-label">监听端口</span>
                <input name="port" aria-label="监听端口" type="number" defaultValue={config.bind_port ?? ""} placeholder="自动分配" min={0} max={65535} disabled={busy} />
                <button type="submit" className="secondary wb-btn-sm" disabled={busy}>保存端口</button>
              </form>
            )}
          </section>
        </>
      )}
    </div>
  );
}

async function runFolderPicker(update: (patch: Partial<ChannelConfig>) => Promise<void>, onError: (error: unknown) => void) {
  try {
    const folder = await chooseFolder();
    if (folder) await update({ follow_global_workspace: false, workspace_path: folder });
  } catch (error) {
    onError(error);
  }
}

export function GptSettingsDialog({
  snapshot,
  surfaceTheme,
  onChangeSurfaceTheme,
  allowListFiles = true,
  wakeOnApproval = true,
  onChangeAllowListFiles,
  onChangeWakeOnApproval,
  presets = [],
  onSavePresets,
  busy,
  copiedKey,
  notice,
  run,
  update,
  copy,
  setMessage,
  close,
}: {
  snapshot?: ChannelSnapshot;
  defaults?: ChannelDefaults;
  surfaceTheme: SurfaceTheme;
  onChangeSurfaceTheme: (theme: SurfaceTheme) => void;
  allowListFiles?: boolean;
  wakeOnApproval?: boolean;
  onChangeAllowListFiles?: (enabled: boolean) => void;
  onChangeWakeOnApproval?: (enabled: boolean) => void;
  presets?: PresetCommand[];
  onSavePresets?: (next: PresetCommand[]) => void;
  busy: boolean;
  copiedKey?: string | null;
  notice: WebBridgeNotice;
  run: Run;
  update: (patch: Partial<ChannelConfig>) => Promise<void>;
  copy: (text: string, key: string) => Promise<unknown>;
  setMessage: (text: string, isError?: boolean) => void;
  onOpenGuide?: () => void;
  close: () => void;
}) {
  const config = snapshot?.config;
  const { savedTunnelId, runtimeKeySaved, tunnelId, setTunnelId, runtimeKeyEditing, setRuntimeKey, setRuntimeKeyFocused, runtimeKeyDisplayValue, handleRuntimeKeyBeforeInput, handleRuntimeKeyPaste, canSaveCredentials, credentialsDirty, handleSaveCredentials } = useGptCredentials(snapshot, run, setMessage);
  return (
    <WebBridgeDialog title="设置 · GPT Chat" titleId="wb-settings-title" onClose={close} notice={notice}>
      <ThemeSection theme={surfaceTheme} busy={busy} onChange={onChangeSurfaceTheme} />
      <PolicySection permission={permissionFromChannel[config?.permission_level ?? "approval"]} shellEnabled={Boolean(config?.shell_enabled)}
        shellAutoApprove={Boolean(config?.shell_auto_approve)} autoStart={Boolean(config?.autostart)} busy={busy || !config}
        onPermission={(value) => void update({ permission_level: permissionToChannel[value] })}
        onShell={(value) => void update({ shell_enabled: value })} onShellAutoApprove={(value) => void update({ shell_auto_approve: value })}
        onAutoStart={(value) => void update({ autostart: value })}
        shared={{ allowListFiles, wakeOnApproval, onAllowListFiles: onChangeAllowListFiles, onWakeOnApproval: onChangeWakeOnApproval }} />
      <section className="wb-setting-group">
        <div className="wb-setting-title">OpenAI Tunnel 配置</div>
        <form
          className="wb-gpt-cred-form"
          onSubmit={(event) => {
            event.preventDefault();
            if (!busy && canSaveCredentials && credentialsDirty) {
              handleSaveCredentials();
            }
          }}
        >
          <div className="wb-gpt-wizard-field">
            <div className="wb-gpt-field-head">
              <label htmlFor="wb-gpt-settings-tunnel-id">Tunnel ID</label>
              <button
                type="button"
                className="wb-gpt-link-btn"
                disabled={busy}
                onClick={() => void run(() => invoke("gemini_web_open_guide_link", { target: "openaiTunnelSettings" }))}
              >
                前往 OpenAI 获取 ↗
              </button>
            </div>
            <div className="wb-gpt-wizard-row">
              <input
                id="wb-gpt-settings-tunnel-id"
                className="wb-mono-input"
                type="text"
                value={tunnelId}
                disabled={busy}
                placeholder="tunnel_…"
                autoComplete="off"
                onChange={(event) => setTunnelId(event.target.value)}
              />
              {tunnelId.trim() && (
                <button
                  type="button"
                  className="secondary wb-btn-sm"
                  aria-label="复制 Tunnel ID"
                  disabled={busy}
                  onClick={() => void run(() => copy(tunnelId.trim(), "settings-gpt-tunnel"))}
                >
                  {copiedKey === "settings-gpt-tunnel" ? "已复制" : "复制"}
                </button>
              )}
            </div>
          </div>
          <div className="wb-gpt-wizard-field">
            <div className="wb-gpt-field-head">
              <label htmlFor="wb-gpt-settings-runtime-key">Runtime API Key</label>
              <button
                type="button"
                className="wb-gpt-link-btn"
                disabled={busy}
                onClick={() => void run(() => invoke("gemini_web_open_guide_link", { target: "openaiApiKeys" }))}
              >
                前往 OpenAI 获取 ↗
              </button>
            </div>
            <div className="wb-gpt-wizard-row">
              <input
                id="wb-gpt-settings-runtime-key"
                type="password"
                value={runtimeKeyDisplayValue}
                disabled={busy}
                autoComplete="off"
                placeholder={runtimeKeySaved ? "已保存在 Windows 安全凭据（输入可更新）" : "输入 Runtime API Key"}
                onFocus={() => setRuntimeKeyFocused(true)}
                onBlur={() => setRuntimeKeyFocused(false)}
                onBeforeInput={handleRuntimeKeyBeforeInput}
                onPaste={handleRuntimeKeyPaste}
                onChange={(event) => {
                  if (runtimeKeyEditing) setRuntimeKey(event.target.value);
                }}
              />
            </div>
          </div>
          <div className="wb-gpt-wizard-actions">
            <span className="wb-gpt-wizard-hint">
              {credentialsDirty
                ? "修改后点击保存即可更新凭据。"
                : runtimeKeySaved && savedTunnelId
                  ? "已安全保存在本机 Windows 凭据中。"
                  : "仅保存在本机 Windows 安全凭据中。"}
            </span>
            <button
              type="submit"
              className="primary wb-btn-sm"
              disabled={busy || !canSaveCredentials || !credentialsDirty}
            >
              保存凭据
            </button>
          </div>
        </form>
        {config && (
          <details className="wb-gpt-port-details">
            <summary>监听端口（{config.bind_port ?? "自动分配"}）</summary>
            <form
              className="wb-matrix-inline-form"
              key={config.bind_port}
              onSubmit={(event) => {
                event.preventDefault();
                const value = String(new FormData(event.currentTarget).get("port") ?? "");
                void update({ bind_port: value ? Number(value) : null });
              }}
            >
              <span className="wb-matrix-inline-label">监听端口</span>
              <input
                name="port"
                aria-label="监听端口"
                type="number"
                defaultValue={config.bind_port ?? ""}
                placeholder="自动分配"
                min={0}
                max={65535}
                disabled={busy}
              />
              <button type="submit" className="secondary wb-btn-sm" disabled={busy}>
                保存端口
              </button>
            </form>
          </details>
        )}
      </section>

      {onSavePresets && <PresetCommandsSection presets={presets} busy={busy} onSavePresets={onSavePresets} />}
    </WebBridgeDialog>
  );
}

export function MatrixSettingsDialog({ current, matrix, close, notice, run, busy, update, openLegacy }: {
  current: ChannelId;
  matrix?: ChannelMatrix;
  close: () => void;
  notice: WebBridgeNotice;
  run: Run;
  busy: boolean;
  update: (channelId: ChannelId, patch: Partial<ChannelConfig>) => Promise<void>;
  refresh?: () => Promise<void>;
  openLegacy?: () => void;
}) {
  const [target, setTarget] = useState<ChannelId>(channelIds.includes(current) ? current : "gemini_web");
  const defaults = matrix?.global_defaults;
  const dialogTitle = `设置 · ${channelNames[target]}`;
  return (
    <WebBridgeDialog title={dialogTitle} titleId="wb-matrix-settings" onClose={close} notice={notice}>
      <div className="wb-matrix-tabs" role="tablist" aria-label="设置范围">
        {channelIds.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={target === id}
            aria-pressed={target === id}
            className={`wb-seg-btn ${target === id ? "selected" : ""}`}
            onClick={() => setTarget(id)}
          >
            {channelNames[id]}
          </button>
        ))}
      </div>
      <ChannelSettings
        key={target}
        channelId={target}
        snapshot={matrix?.channels[target]}
        defaults={defaults}
        busy={busy}
        update={(patch) => update(target, patch)}
        onError={(error) => void run(async () => { throw error; })}
      />
      {openLegacy && target !== "gpt_chat" && (
        <div className="wb-matrix-footer">
          <button type="button" className="secondary wb-btn-sm" onClick={openLegacy}>当前通道高级接入设置</button>
        </div>
      )}
    </WebBridgeDialog>
  );
}

export function ChannelLogsDialog({ matrix, focused, close, openLegacy }: {
  matrix?: ChannelMatrix;
  focused: ChannelId;
  close: () => void;
  openLegacy?: () => void;
}) {
  const [all, setAll] = useState(false);
  return (
    <WebBridgeDialog title="诊断流水" titleId="wb-matrix-logs" onClose={close} notice={null}>
      <section className="wb-setting-group">
        <SettingsToggle label="查看全部已启动通道" checked={all} disabled={false} onChange={setAll} />
      </section>
      {openLegacy && (
        <div className="wb-matrix-footer">
          <button type="button" className="secondary wb-btn-sm" onClick={openLegacy}>更多诊断信息</button>
        </div>
      )}
      <MatrixActivity matrix={matrix} focused={focused} all={all} />
    </WebBridgeDialog>
  );
}

export function MatrixActivity({ matrix, focused, all, toolsOnly = false }: {
  matrix?: ChannelMatrix;
  focused: ChannelId;
  all: boolean;
  toolsOnly?: boolean;
}) {
  const logs = (all ? channelIds.filter((id) => {
    return matrix?.channels[id]?.running === true;
  }) : [focused]).flatMap((id) => matrix?.channels[id]?.logs ?? [])
    .filter((log) => !toolsOnly || isToolCallLog(log.message))
    .sort((a, b) => b.tsMs - a.tsMs);
  return (
    <div className="wb-matrix-logs" role="log">
      {logs.length === 0 && <p>暂无流水。</p>}
      {logs.map((log, index) => <p key={index}>{formatLogTime(log.tsMs)} · <strong>{channelNames[log.channel_id]}</strong> · {log.message}</p>)}
    </div>
  );
}

export function GptChannelPanel({
  snapshot,
  nowMs,
  busy,
  run,
  update,
  onOpenProjects,
  setMessage,
}: {
  snapshot?: ChannelSnapshot;
  nowMs: number;
  busy: boolean;
  run: Run;
  update: (patch: Partial<ChannelConfig>) => Promise<void>;
  onOpenProjects: () => void;
  setMessage: (text: string, isError?: boolean) => void;
}) {
  const [expandedApproval, setExpandedApproval] = useState<string | null>(null);
  const [expandedChange, setExpandedChange] = useState<string | null>(null);
  const [fullTextMode, setFullTextMode] = useState<Record<string, boolean>>({});
  const activity: ActivityFeedEntry[] = [
    ...(snapshot?.logs.flatMap((log, index): ActivityFeedEntry[] =>
      isToolCallLog(log.message) ? [{ kind: "tool", at: log.tsMs, log, index }] : [],
    ) ?? []),
    ...(snapshot?.recent_changes.map((change): ActivityFeedEntry => ({
      kind: "change",
      at: change.createdAtMs,
      change,
    })) ?? []),
  ].sort((a, b) => b.at - a.at);

  const config = snapshot?.config;
  const rawPerm = config?.permission_level ?? "approval";
  const currentPerm = permissionFromChannel[rawPerm];
  const currentAutoStart = Boolean(config?.autostart);
  const currentShellEnabled = Boolean(config?.shell_enabled);
  const selectedFolder = snapshot?.workspace_path ?? "";
  const running = Boolean(snapshot?.enabled && snapshot.status !== "stopped");
  const statusDotClass =
    snapshot?.status === "ready"
      ? "status-ready"
      : snapshot?.status === "starting" || snapshot?.status === "reconnecting"
        ? "status-starting"
        : snapshot?.status === "fault"
          ? "status-fault"
          : "status-unknown";
  const statusTitle =
    snapshot?.status === "ready"
      ? "GPT Chat 桥接已就绪"
      : snapshot?.status === "reconnecting"
        ? "GPT Chat 正在恢复连接…"
        : snapshot?.status === "starting"
        ? "正在启动 GPT Chat 桥接…"
        : snapshot?.status === "fault"
          ? "GPT Chat 桥接异常"
          : "GPT Chat 桥接未启动";

  return (
    <>
      <ChannelWorkspaceBar folder={selectedFolder} permission={currentPerm} autoStart={currentAutoStart}
        shellEnabled={currentShellEnabled} busy={busy || !config}
        onPermission={(mode) => void update({ permission_level: permissionToChannel[mode] })}
        onAutoStart={(enabled) => void update({ autostart: enabled })}
        onShell={(enabled) => void update({ shell_enabled: enabled })}
        onOpenProjects={onOpenProjects} />

      <div className="wb-page-body">
        <ApprovalsAndTasksSection
          channel="gpt_chat"
          pendingOAuth={[]}
          pendingFiles={snapshot?.pending ?? []}
          presetTasks={snapshot?.preset_tasks ?? []}
          expandedApproval={expandedApproval}
          setExpandedApproval={setExpandedApproval}
          fullTextMode={fullTextMode}
          setFullTextMode={setFullTextMode}
          nowMs={nowMs}
          busy={busy}
          run={run}
          setMessage={setMessage}
        />
        <ChannelStatusBar title={connectionEvidenceLabel(snapshot,statusTitle)} dotClass={statusDotClass} running={running} busy={busy}
          onStart={() => void run(async () => { await setChannelEnabled("gpt_chat", true); setMessage("已启动 GPT Chat 本机桥接。"); })}
          onStop={() => void run(async () => { await setChannelEnabled("gpt_chat", false); setMessage("已停止 GPT Chat 本机桥接。"); })} />
        {snapshot?.status === "reconnecting" && snapshot.connection_detail && <p className="wb-muted" role="status">{snapshot.connection_detail}</p>}
        {snapshot?.last_error && (
          <div className="fault-banner" role="alert">
            <div>
              <strong>连接异常</strong>
              <p>{snapshot.last_error}</p>
            </div>
          </div>
        )}
        <ActivityFeedSection
          channel="gpt_chat"
          activity={activity}
          expandedChange={expandedChange}
          setExpandedChange={setExpandedChange}
          busy={busy}
          run={run}
          setMessage={setMessage}
        />
      </div>
    </>
  );
}
