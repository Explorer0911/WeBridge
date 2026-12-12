import { invoke } from "@tauri-apps/api/core";
import type { ChannelConfig, ChannelDefaults, ChannelMatrix, ChannelSnapshot } from "../hooks/useChannelMatrix";
import { GptSettingsDialog } from "./ChannelMatrixPanels";
import { ProjectSwitcherModal } from "./ProjectSwitcherModal";
import { WebBridgeDiagnosticsModal } from "./WebBridgeDiagnosticsModal";
import { WebBridgeDialog } from "./WebBridgeDialog";
import { WebBridgeSettingsModal } from "./WebBridgeSettingsModal";
import { WorkspaceContext } from "./WorkspaceContext";
import type {
  ApprovedClient,
  BridgeChannel,
  LogEntry,
  PermissionLevel,
  PresetCommand,
  StaticClientCreds,
  SurfaceTheme,
  TailscaleEngine,
  WebBridgeModal,
  WebBridgePage,
  WebBridgeStatus,
} from "./webBridgeTypes";

export function WeBridgeModals(props: {
  activeModal: WebBridgeModal;
  onClose: () => void;
  channel: BridgeChannel;
  projectsChannelLabel?: string;
  loopbackChannel: "local" | "deepSeek";
  page: WebBridgePage;
  isDeepSeek: boolean;
  selectedFolder: string;
  loopbackFolder: string;
  savedFolders: string[];
  rememberSelectedFolders: boolean;
  busy: boolean;
  toast: { text: string; isError: boolean } | null;
  setMessage: (text: string, isError?: boolean) => void;
  run: (operation: () => Promise<unknown>) => Promise<void>;
  selectFolder: (target: string) => Promise<void>;
  removeFolder: (path: string) => Promise<void>;
  saveFolder: (path: string) => Promise<void>;
  setRememberFolders: (enabled: boolean) => void;
  chooseOtherFolder: () => Promise<void>;
  webRunning: boolean;
  loopbackRunning: boolean;
  webUrl?: string | null;
  loopbackUrl?: string | null;
  startBridge: (
    target: BridgeChannel,
    options?: { replaceRunning?: boolean; extensionOverride?: string },
  ) => Promise<boolean>;
  stopBridge: (target: BridgeChannel) => Promise<void>;
  gptFocused?: boolean;
  gptSnapshot?: ChannelSnapshot;
  gptDefaults?: ChannelDefaults;
  onUpdateGpt?: (patch: Partial<ChannelConfig>) => Promise<void>;
  onRunGpt?: (operation: () => Promise<unknown>) => Promise<void>;
  onCopyText?: (value: string, key: string) => Promise<unknown>;
  onOpenGptGuide?: () => void;
  currentPerm: PermissionLevel;
  currentShellEnabled: boolean;
  currentShellAutoApprove: boolean;
  updateShellEnabled: (enabled: boolean) => void;
  updateShellAutoApprove: (enabled: boolean) => void;
  updateAutoStart: (enabled: boolean) => void;
  allowListFiles: boolean;
  wakeOnApproval: boolean;
  currentAutoStart: boolean;
  tailscaleEngine: TailscaleEngine;
  tailscaleHostname: string;
  invalidHostname: boolean;
  tailscaleAuthKey: string;
  loopbackPort: string;
  invalidLoopbackPort: boolean;
  extensionOrigin: string;
  deepseekExtensionOrigin: string;
  currentPresets: PresetCommand[];
  approvedClients: ApprovedClient[];
  staticCreds: StaticClientCreds | null;
  changePermission: (mode: PermissionLevel) => Promise<void>;
  setAllowListFiles: (enabled: boolean) => void;
  setWakeOnApproval: (enabled: boolean) => void;
  setTailscaleEngine: (engine: TailscaleEngine) => void;
  setTailscaleAuthKey: (value: string) => void;
  setTailscaleHostname: (value: string) => void;
  resetEmbeddedTailscale: () => Promise<boolean>;
  requestTailscaleReauthorization: () => void;
  setLocalPort: (value: string) => void;
  setDeepseekPort: (value: string) => void;
  setExtensionOrigin: (value: string) => void;
  setDeepseekExtensionOrigin: (value: string) => void;
  saveExtensionOrigin: (target: "local" | "deepSeek", nextOrigin: string) => Promise<void>;
  savePresets: (next: PresetCommand[]) => Promise<void>;
  createStaticClient: (name: string, redirectUri: string) => Promise<void>;
  matrix?: ChannelMatrix;
  status: WebBridgeStatus | null;
  idleLogs: LogEntry[];
  localIdleLogs: LogEntry[];
  deepseekIdleLogs: LogEntry[];
  statusUnavailable: boolean;
  surfaceTheme: SurfaceTheme;
  onChangeSurfaceTheme: (theme: SurfaceTheme) => void;
  copiedKey: string | null;
  copyConnection: (
    url: string,
    tokenOnly?: boolean,
    target?: BridgeChannel,
    key?: string,
  ) => Promise<void>;
  onOpenProjectsModal: () => void;
}) {
  const {
    activeModal,
    onClose,
    channel,
    projectsChannelLabel,
    loopbackChannel,
    page,
    isDeepSeek,
    selectedFolder,
    loopbackFolder,
    savedFolders,
    rememberSelectedFolders,
    busy,
    toast,
    setMessage,
    run,
    selectFolder,
    removeFolder,
    saveFolder,
    setRememberFolders,
    chooseOtherFolder,
    webRunning,
    loopbackRunning,
    webUrl,
    loopbackUrl,
    startBridge,
    stopBridge,
    gptFocused,
    gptSnapshot,
    gptDefaults,
    onUpdateGpt,
    onRunGpt,
    onCopyText,
    onOpenGptGuide,
    currentPerm,
    currentShellEnabled,
    currentShellAutoApprove,
    updateShellEnabled,
    updateShellAutoApprove,
    updateAutoStart,
    allowListFiles,
    wakeOnApproval,
    currentAutoStart,
    tailscaleEngine,
    tailscaleHostname,
    invalidHostname,
    tailscaleAuthKey,
    loopbackPort,
    invalidLoopbackPort,
    extensionOrigin,
    deepseekExtensionOrigin,
    currentPresets,
    approvedClients,
    staticCreds,
    changePermission,
    setAllowListFiles,
    setWakeOnApproval,
    setTailscaleEngine,
    setTailscaleAuthKey,
    setTailscaleHostname,
    resetEmbeddedTailscale,
    requestTailscaleReauthorization,
    setLocalPort,
    setDeepseekPort,
    setExtensionOrigin,
    setDeepseekExtensionOrigin,
    saveExtensionOrigin,
    savePresets,
    createStaticClient,
    matrix,
    status,
    idleLogs,
    localIdleLogs,
    deepseekIdleLogs,
    statusUnavailable,
    surfaceTheme,
    onChangeSurfaceTheme,
    copiedKey,
    copyConnection,
    onOpenProjectsModal,
  } = props;

  if (activeModal === "projects") {
    return (
      <ProjectSwitcherModal
        channel={channel}
        channelLabel={gptFocused ? "GPT Chat" : projectsChannelLabel}
        currentFolder={gptFocused ? gptSnapshot?.workspace_path ?? "" : selectedFolder}
        savedFolders={matrix?.global_defaults.recent_folders ?? savedFolders}
        busy={busy}
        onSelectFolder={(target) => void run(() => selectFolder(target))}
        onRemoveFolder={(target) => void run(() => removeFolder(target))}
        onSaveFolder={(target) => void run(() => saveFolder(target))}
        onChooseOtherFolder={() => void run(chooseOtherFolder)}
        notice={toast}
        onClose={onClose}
      />
    );
  }

  if (activeModal === "settings" && gptFocused) {
    return (
      <GptSettingsDialog
        snapshot={gptSnapshot}
        defaults={gptDefaults}
        surfaceTheme={surfaceTheme}
        onChangeSurfaceTheme={onChangeSurfaceTheme}
        allowListFiles={allowListFiles}
        wakeOnApproval={wakeOnApproval}
        onChangeAllowListFiles={setAllowListFiles}
        onChangeWakeOnApproval={setWakeOnApproval}
        presets={currentPresets}
        onSavePresets={(next) => void run(() => savePresets(next))}
        busy={busy}
        copiedKey={copiedKey}
        notice={toast}
        run={onRunGpt ?? run}
        update={onUpdateGpt ?? (async () => {})}
        copy={onCopyText ?? (async () => {})}
        setMessage={setMessage}
        onOpenGuide={onOpenGptGuide}
        close={onClose}
      />
    );
  }

  if (activeModal === "settings") {
    const endpointUrl = page === "web" ? webUrl : loopbackUrl;
    return (
      <WebBridgeSettingsModal
        isRunning={channel === "web" ? webRunning : loopbackRunning}
        page={page}
        webRunning={webRunning}
        endpointUrl={endpointUrl}
        copiedKey={copiedKey}
        onCopyEndpoint={(tokenOnly) => {
          if (endpointUrl) {
            void copyConnection(
              endpointUrl,
              tokenOnly,
              channel,
              `settings-${page}-${tokenOnly ? "token" : "url"}`,
            );
          }
        }}
        busy={busy}
        permissionLevel={currentPerm}
        shellEnabled={currentShellEnabled}
        shellAutoApprove={currentShellAutoApprove}
        allowListFiles={allowListFiles}
        wakeOnApproval={wakeOnApproval}
        autoStart={currentAutoStart}
        surfaceTheme={surfaceTheme}
        onChangeSurfaceTheme={onChangeSurfaceTheme}
        tailscaleEngine={tailscaleEngine}
        tailscaleHostname={tailscaleHostname}
        invalidHostname={invalidHostname}
        tailscaleAuthKey={tailscaleAuthKey}
        localPort={loopbackPort}
        invalidLocalPort={invalidLoopbackPort}
        extensionOrigin={isDeepSeek ? deepseekExtensionOrigin : extensionOrigin}
        presets={currentPresets}
        approvedClients={approvedClients}
        staticCreds={staticCreds}
        onChangePermission={(mode) => void run(() => changePermission(mode))}
        onChangeShellEnabled={updateShellEnabled}
        onChangeShellAutoApprove={updateShellAutoApprove}
        onChangeAllowListFiles={setAllowListFiles}
        onChangeWakeOnApproval={setWakeOnApproval}
        onChangeAutoStart={updateAutoStart}
        onChangeTailscaleEngine={(engine) => {
          setTailscaleEngine(engine);
          setTailscaleAuthKey("");
        }}
        onChangeTailscaleHostname={setTailscaleHostname}
        onChangeTailscaleAuthKey={setTailscaleAuthKey}
        onResetTailscale={() =>
          void run(async () => {
            const removed = await resetEmbeddedTailscale();
            setMessage(
              removed
                ? "已重置内置 Tailscale 登录"
                : "本机没有已保存的内置 Tailscale 登录",
            );
          })
        }
        onReauthorizeTailscale={requestTailscaleReauthorization}
        onChangeLocalPort={isDeepSeek ? setDeepseekPort : setLocalPort}
        onChangeExtensionOrigin={
          isDeepSeek ? setDeepseekExtensionOrigin : setExtensionOrigin
        }
        onSaveExtensionOrigin={(nextOrigin) =>
          run(() => saveExtensionOrigin(loopbackChannel, nextOrigin))
        }
        onSavePresets={(next) => void run(() => savePresets(next))}
        onRevokeOAuth={(clientId) =>
          void run(async () =>
            setMessage(
              await invoke<string>("gemini_web_oauth_revoke", { clientId }),
            ),
          )
        }
        onCreateStaticClient={(name, redirectUri) =>
          void run(() => createStaticClient(name, redirectUri))
        }
        notice={toast}
        onClose={onClose}
      />
    );
  }

  if (activeModal === "reauthorize") {
    return (
      <WebBridgeDialog
        title="重新授权 Tailscale"
        titleId="wb-reauthorize-title"
        variant="dialog"
        closeLabel="取消"
        notice={toast}
        onClose={() => {
          if (!busy) onClose();
        }}
      >
        <p>
          Web 桥接将短暂离线。应用会清除本机保存的节点身份并重新启动，随后可使用新的登录链接。
        </p>
        <div className="dialog-actions">
          <button
            type="button"
            className="primary wb-btn-sm"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                await resetEmbeddedTailscale();
                await startBridge("web", { replaceRunning: false });
                onClose();
                setMessage("内置 Tailscale 已重新启动，等待登录链接。");
              })
            }
          >
            确认重新授权
          </button>
        </div>
      </WebBridgeDialog>
    );
  }

  if (activeModal === "diagnostics") {
    return (
      <WebBridgeDiagnosticsModal
        matrix={matrix}
        status={status}
        gptSnapshot={gptSnapshot}
        idleLogs={idleLogs}
        localIdleLogs={localIdleLogs}
        deepseekIdleLogs={deepseekIdleLogs}
        statusUnavailable={statusUnavailable}
        busy={busy}
        copiedKey={copiedKey}
        onCopyEndpoint={(url, target, tokenOnly) =>
          void copyConnection(
            url,
            tokenOnly,
            target,
            `diag-${target}-${tokenOnly ? "token" : "url"}`,
          )
        }
        onCopyGptValue={onCopyText ? (value, key) => void onCopyText(value, key) : undefined}
        onCopyGptToken={
          onCopyText
            ? () =>
                void run(async () => {
                  const connection = await invoke<{ token: string }>(
                    "gemini_web_loopback_connection",
                    { channel: "gpt_chat" },
                  );
                  await onCopyText(connection.token, "diag-gpt-token");
                })
            : undefined
        }
        onClearLogs={(target) =>
          void run(async () => {
            const targets =
              target === "all"
                ? (["web", "local", "deepSeek", "gpt_chat"] as const)
                : target === "gptChat"
                  ? (["gpt_chat"] as const)
                  : [target];
            for (const ch of targets) {
              await invoke("gemini_web_clear_logs", { channel: ch });
            }
          })
        }
        notice={toast}
        onClose={onClose}
      />
    );
  }

  if (activeModal === "context") {
    return (
      <WorkspaceContext
        key={loopbackChannel + ":" + loopbackFolder}
        channel={loopbackChannel}
        folder={loopbackFolder}
        onChooseFolder={onOpenProjectsModal}
        onClose={onClose}
      />
    );
  }

  return null;
}
