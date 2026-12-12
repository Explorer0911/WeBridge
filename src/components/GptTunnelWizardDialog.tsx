import { invoke } from "@tauri-apps/api/core";
import { useGptCredentials } from "../hooks/useGptCredentials";
import type { ChannelConfig, ChannelPermission, ChannelSnapshot } from "../hooks/useChannelMatrix";
import { ReadinessCheck, type Readiness } from "./ReadinessCheck";
import { WebBridgeDialog, type WebBridgeNotice } from "./WebBridgeDialog";

type Run = (operation: () => Promise<unknown>) => Promise<void>;

const permissionOptions: Array<{ value: ChannelPermission; label: string }> = [
  { value: "read_only", label: "只读" },
  { value: "approval", label: "读写审批" },
  { value: "auto_read", label: "仅写审批" },
  { value: "direct_read_write", label: "直接读写" },
];

type GptGuideTarget =
  | "openaiTunnelSettings"
  | "openaiApiKeys"
  | "chatgptPluginsSettings"
  | "chatgptCustomConnector";

function serviceReadiness(status?: ChannelSnapshot["status"]): Readiness {
  switch (status) {
    case "ready":
      return "ready";
    case "starting":
    case "reconnecting":
      return "checking";
    case "fault":
      return "error";
    default:
      return "pending";
  }
}

export function GptTunnelWizardDialog({
  snapshot,
  busy,
  notice,
  run,
  update,
  copy,
  setMessage,
  close,
}: {
  snapshot?: ChannelSnapshot;
  busy: boolean;
  notice: WebBridgeNotice;
  run: Run;
  update: (patch: Partial<ChannelConfig>) => Promise<void>;
  copy: (text: string) => Promise<unknown>;
  setMessage: (text: string, isError?: boolean) => void;
  close: () => void;
}) {
  const { savedTunnelId, runtimeKeySaved, tunnelId, setTunnelId, runtimeKeyEditing, setRuntimeKey, setRuntimeKeyFocused, runtimeKeyDisplayValue, handleRuntimeKeyBeforeInput, handleRuntimeKeyPaste, canSaveCredentials, handleSaveCredentials } = useGptCredentials(snapshot, run, setMessage);
  const openGuideLink = (target: GptGuideTarget) => {
    void run(() => invoke("gemini_web_open_guide_link", { target }));
  };

  const handleChooseFolder = () => {
    void run(async () => {
      const folder = await invoke<string | null>("gemini_web_choose_folder");
      if (folder) {
        await update({ follow_global_workspace: false, workspace_path: folder });
      }
    });
  };

  const config = snapshot?.config;
  const running = Boolean(snapshot?.enabled && snapshot.status !== "stopped");
  const credentialsReady = Boolean(savedTunnelId && runtimeKeySaved);
  const workspaceReady = Boolean(snapshot?.workspace_path);
  const allReady = credentialsReady && workspaceReady && snapshot?.status === "ready";

  return (
    <WebBridgeDialog
      title="GPT Chat 接入向导"
      titleId="wb-gpt-tunnel-wizard"
      onClose={close}
      notice={notice}
    >
      <div className="wb-gpt-wizard">
        <section className="wb-setting-group">
          <div className="wb-setting-title">1. OpenAI Tunnel 凭据</div>
          <div className="wb-gpt-wizard-field">
            <label htmlFor="wb-gpt-tunnel-id">Tunnel ID</label>
            <div className="wb-gpt-wizard-row">
              <input
                id="wb-gpt-tunnel-id"
                type="text"
                value={tunnelId}
                disabled={busy}
                placeholder="tunnel_…"
                autoComplete="off"
                onChange={(event) => setTunnelId(event.target.value)}
              />
              <button
                type="button"
                className="secondary wb-btn-sm"
                disabled={busy}
                onClick={() => openGuideLink("openaiTunnelSettings")}
              >
                打开 Tunnel ID 设置
              </button>
            </div>
          </div>

          <div className="wb-gpt-wizard-field">
            <label htmlFor="wb-gpt-runtime-key">Runtime API Key</label>
            <div className="wb-gpt-wizard-row">
              <input
                id="wb-gpt-runtime-key"
                type="password"
                value={runtimeKeyDisplayValue}
                disabled={busy}
                autoComplete="off"
                placeholder={
                  runtimeKeySaved ? "已安全保存至 Windows 安全凭据" : "输入 Runtime API Key"
                }
                onFocus={() => setRuntimeKeyFocused(true)}
                onBlur={() => setRuntimeKeyFocused(false)}
                onBeforeInput={handleRuntimeKeyBeforeInput}
                onPaste={handleRuntimeKeyPaste}
                onChange={(event) => {
                  if (runtimeKeyEditing) setRuntimeKey(event.target.value);
                }}
              />
              <button
                type="button"
                className="secondary wb-btn-sm"
                disabled={busy}
                onClick={() => openGuideLink("openaiApiKeys")}
              >
                打开 Runtime API Key 设置
              </button>
            </div>
          </div>

          <div className="wb-gpt-wizard-actions">
            <span className="wb-gpt-wizard-hint">Runtime API Key 仅保存在 Windows 安全凭据中。</span>
            <button
              type="button"
              className="primary wb-btn-sm"
              disabled={busy || !canSaveCredentials}
              onClick={handleSaveCredentials}
            >
              保存凭据
            </button>
          </div>
        </section>

        <section className="wb-setting-group">
          <div className="wb-setting-title">2. 项目目录与本地桥接</div>
          <div className="wb-gpt-wizard-row">
            <span className="wb-gpt-wizard-path" title={snapshot?.workspace_path ?? ""}>
              {snapshot?.workspace_path ?? "尚未选择项目文件夹"}
            </span>
            <button
              type="button"
              className="secondary wb-btn-sm"
              disabled={busy}
              onClick={handleChooseFolder}
            >
              选择项目文件夹
            </button>
          </div>

          {config && (
            <>
              <div
                className="wb-segmented"
                role="radiogroup"
                aria-label="GPT Chat 权限模式"
              >
                {permissionOptions.map((item) => (
                  <button
                    key={item.value}
                    type="button"
                    role="radio"
                    aria-checked={config.permission_level === item.value}
                    disabled={busy}
                    className={`wb-seg-btn ${config.permission_level === item.value ? "selected" : ""}`}
                    onClick={() => void update({ permission_level: item.value })}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
              <label className="wb-toggle-row">
                <span>启用命令行</span>
                <input
                  type="checkbox"
                  role="switch"
                  className="wb-toggle"
                  checked={config.shell_enabled}
                  disabled={busy || config.permission_level === "read_only"}
                  onChange={(event) => void update({ shell_enabled: event.target.checked })}
                />
              </label>
            </>
          )}

          <div className="wb-gpt-wizard-actions">
            <span className="wb-gpt-wizard-hint">
              {running
                ? "GPT Chat 本地桥接已运行。"
                : "选择工作目录后启动 GPT Chat 本地桥接。"}
            </span>
            <button
              type="button"
              className={running ? "secondary service-stop wb-btn-sm" : "primary wb-btn-sm"}
              disabled={busy || (!running && (!workspaceReady || !credentialsReady))}
              onClick={() =>
                void run(async () => {
                  await invoke("set_channel_enabled", {
                    channelId: "gpt_chat",
                    enabled: !running,
                  });
                  setMessage(running ? "已停止 GPT Chat 本机桥接。" : "已启动 GPT Chat 本机桥接。");
                })
              }
            >
              {running ? "停止桥接" : "启动桥接"}
            </button>
          </div>
        </section>

        <section className="wb-setting-group">
          <div className="wb-setting-title">3. 在 ChatGPT 连接自定义插件</div>
          <p className="wb-gpt-wizard-hint">
            优先重新连接同一 Tunnel ID 对应的现有插件并刷新工具。首次接入时，在 ChatGPT 的开发者模式中创建插件，选择 Tunnel 和下方 Tunnel ID，认证方式选择「无认证」。
          </p>
          <div className="wb-matrix-controls">
            <button
              type="button"
              className="secondary wb-btn-sm"
              disabled={busy}
              onClick={() => openGuideLink("chatgptPluginsSettings")}
            >
              打开 ChatGPT 插件设置
            </button>
            <button
              type="button"
              className="secondary wb-btn-sm"
              disabled={busy}
              onClick={() => openGuideLink("chatgptCustomConnector")}
            >
              打开新建插件页
            </button>
          </div>

          <div className="wb-gpt-copy-list">
            <div className="wb-gpt-copy-row">
              <span className="wb-gpt-copy-label">名称</span>
              <code className="wb-gpt-copy-value">WeBridge</code>
              <button
                type="button"
                className="secondary wb-btn-sm"
                disabled={busy}
                onClick={() => void run(() => copy("WeBridge"))}
              >
                复制
              </button>
            </div>
            <div className="wb-gpt-copy-row">
              <span className="wb-gpt-copy-label">Tunnel ID</span>
              <code className="wb-gpt-copy-value">{savedTunnelId || "尚未保存"}</code>
              <button
                type="button"
                className="secondary wb-btn-sm"
                disabled={busy || !savedTunnelId}
                onClick={() => savedTunnelId && void run(() => copy(savedTunnelId))}
              >
                复制
              </button>
            </div>
          </div>
        </section>

        <section className="wb-setting-group">
          <div className="wb-setting-title">4. 就绪检查</div>
          <div className="wb-gpt-readiness">
            <ReadinessCheck
              label="OpenAI Tunnel 凭据"
              status={credentialsReady ? "ready" : "pending"}
            />
            <ReadinessCheck
              label="工作目录"
              status={workspaceReady ? "ready" : "pending"}
            />
            <ReadinessCheck
              label="GPT Chat 本地服务"
              status={serviceReadiness(snapshot?.status)}
            />
          </div>
          <p className="wb-muted">发生 Session terminated 时，先确认 Tunnel ID 指向此通道，再重新连接现有应用并刷新工具列表，然后从新对话复测。</p>
          {allReady && (
            <p className="wb-gpt-wizard-success">
              本机隧道已就绪。请在 ChatGPT 中测试 workspace_context 和 filesystem（list）。
            </p>
          )}
        </section>
      </div>
    </WebBridgeDialog>
  );
}
