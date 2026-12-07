import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { needsSetupWizard } from "../components/SetupWizard";
import type {
  BridgeChannel,
  LogEntry,
  PresetCommand,
  SavedConfig,
  TailscaleEngine,
  WebBridgeModal,
  WebBridgePage,
  WebBridgeStatus,
} from "../components/webBridgeTypes";

export type BridgeStatusPayload = {
  bridge: WebBridgeStatus | null;
  idleLogs: LogEntry[];
  localIdleLogs?: LogEntry[];
  deepseekIdleLogs?: LogEntry[];
};

export function useBridgeStatus(params: {
  initialStatus: WebBridgeStatus | null;
  initialModal: WebBridgeModal;
  hasInitialPage: boolean;
}) {
  const { initialStatus, initialModal, hasInitialPage } = params;

  const [wizardStep, setWizardStep] = useState<number | null>(() => null);
  const [webFolder, setWebFolder] = useState(initialStatus?.folder ?? "");
  const [localFolder, setLocalFolder] = useState(
    initialStatus?.localFolder ?? initialStatus?.folder ?? "",
  );
  const [deepseekFolder, setDeepseekFolder] = useState(
    initialStatus?.deepseekFolder ?? initialStatus?.folder ?? "",
  );
  const [recentFolders, setRecentFolders] = useState<string[]>(
    initialStatus?.recentFolders ?? [],
  );
  const [rememberFolders, setRememberFolders] = useState(
    initialStatus?.rememberFolders ?? true,
  );
  const [tailscaleEngine, setTailscaleEngine] = useState<TailscaleEngine>(
    initialStatus?.tailscaleEngine ?? "embedded",
  );
  const [tailscaleHostname, setTailscaleHostname] = useState("webridge");
  const [tailscaleAuthKey, setTailscaleAuthKey] = useState("");
  const [localPort, setLocalPort] = useState("38450");
  const [deepseekPort, setDeepseekPort] = useState("38451");
  const [extensionOrigin, setExtensionOrigin] = useState("");
  const [deepseekExtensionOrigin, setDeepseekExtensionOrigin] = useState("");
  const [permissionLevel, setPermissionLevel] = useState(
    initialStatus?.permissionLevel ?? ("autoRead" as const),
  );
  const [localPermissionLevel, setLocalPermissionLevel] = useState(
    initialStatus?.localPermissionLevel ?? initialStatus?.permissionLevel ?? ("autoRead" as const),
  );
  const [deepseekPermissionLevel, setDeepseekPermissionLevel] = useState(
    initialStatus?.deepseekPermissionLevel ?? initialStatus?.permissionLevel ?? ("autoRead" as const),
  );
  const [shellEnabledByChannel, setShellEnabledByChannel] = useState<Record<BridgeChannel, boolean>>({
    web: initialStatus?.shellEnabled ?? true,
    local: initialStatus?.localShellEnabled ?? true,
    deepSeek: initialStatus?.deepseekShellEnabled ?? true,
  });
  const [allowListFiles, setAllowListFiles] = useState(
    initialStatus?.allowListFiles ?? true,
  );
  const [wakeOnApproval, setWakeOnApproval] = useState(true);
  const [autoStart, setAutoStart] = useState(initialStatus?.autoStart ?? false);
  const [localAutoStart, setLocalAutoStart] = useState(initialStatus?.localAutoStart ?? false);
  const [deepseekAutoStart, setDeepseekAutoStart] = useState(
    initialStatus?.deepseekAutoStart ?? false,
  );
  const [presets, setPresets] = useState<PresetCommand[]>(initialStatus?.presets ?? []);

  const [status, setStatus] = useState<WebBridgeStatus | null>(initialStatus);
  const [idleLogs, setIdleLogs] = useState<LogEntry[]>([]);
  const [localIdleLogs, setLocalIdleLogs] = useState<LogEntry[]>([]);
  const [deepseekIdleLogs, setDeepseekIdleLogs] = useState<LogEntry[]>([]);
  const [statusUnavailable, setStatusUnavailable] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());

  const statusRequest = useRef(0);
  const userSwitchedPage = useRef(hasInitialPage);

  const applySavedConfig = useCallback(
    (cfg: SavedConfig | null | undefined) => {
      if (!cfg) return;
      if (!initialStatus && !initialModal && !userSwitchedPage.current && needsSetupWizard(cfg)) {
        setWizardStep(1);
      }
      setWebFolder(cfg.folder);
      setLocalFolder(cfg.localFolder ?? cfg.folder);
      setDeepseekFolder(cfg.deepseekFolder ?? cfg.folder);
      if (Array.isArray(cfg.recentFolders)) setRecentFolders(cfg.recentFolders);
      setTailscaleEngine(cfg.tailscaleEngine ?? "embedded");
      setTailscaleHostname(cfg.tailscaleHostname ?? "webridge");
      setLocalPort(cfg.localPort === 0 ? "" : String(cfg.localPort ?? 38450));
      setDeepseekPort(cfg.deepseekPort === 0 ? "" : String(cfg.deepseekPort ?? 38451));
      setExtensionOrigin(cfg.extensionOrigin ?? "");
      setDeepseekExtensionOrigin(cfg.deepseekExtensionOrigin ?? "");
      setRememberFolders(cfg.rememberFolders ?? true);
      setPermissionLevel(cfg.permissionLevel ?? "autoRead");
      setLocalPermissionLevel(cfg.localPermissionLevel ?? cfg.permissionLevel ?? "autoRead");
      setDeepseekPermissionLevel(cfg.deepseekPermissionLevel ?? cfg.permissionLevel ?? "autoRead");
      setShellEnabledByChannel({
        web: cfg.shellEnabled ?? true,
        local: cfg.localShellEnabled ?? true,
        deepSeek: cfg.deepseekShellEnabled ?? true,
      });
      setAllowListFiles(cfg.allowListFiles ?? true);
      setWakeOnApproval(cfg.wakeOnApproval ?? true);
      setAutoStart(cfg.autoStart ?? false);
      setLocalAutoStart(cfg.localAutoStart ?? false);
      setDeepseekAutoStart(cfg.deepseekAutoStart ?? false);
      if (Array.isArray(cfg.presets)) setPresets(cfg.presets);
    },
    [initialModal, initialStatus],
  );

  const refresh = useCallback(async (isLive: () => boolean = () => true) => {
    const request = ++statusRequest.current;
    try {
      const next = await invoke<BridgeStatusPayload>("gemini_web_status");
      if (request === statusRequest.current && isLive()) {
        setStatus(next.bridge);
        setIdleLogs(next.idleLogs);
        setLocalIdleLogs(next.localIdleLogs ?? []);
        setDeepseekIdleLogs(next.deepseekIdleLogs ?? []);
        setStatusUnavailable(false);
        setNowMs(Date.now());
      }
    } catch (error) {
      if (request === statusRequest.current && isLive()) setStatusUnavailable(true);
      throw error;
    }
  }, []);

  useEffect(() => {
    let live = true;
    void invoke<SavedConfig>("gemini_web_load_config")
      .then((cfg) => {
        if (!live) return;
        applySavedConfig(cfg);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [applySavedConfig]);

  useEffect(() => {
    let live = true;
    let pending = false;
    let unlisten: (() => void) | undefined;

    async function poll() {
      if (pending) return;
      pending = true;
      try {
        await refresh(() => live);
      } catch {
        // Foreground actions surface explicit errors.
      } finally {
        pending = false;
      }
    }

    void poll();
    void listen("gemini-web-changed", () => void poll())
      .then((fn) => {
        if (live) unlisten = fn;
        else fn();
      })
      .catch(() => undefined);
    const getPollIntervalMs = () => {
      if (document.hidden) return 8000;
      return Boolean(status?.mcpUrl || status?.localRunning || status?.deepseekRunning)
        ? 2000
        : 5000;
    };
    let currentMs = getPollIntervalMs();
    const onVisibilityChange = () => {
      if (!document.hidden && live) {
        void poll();
      }
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    let timer = window.setInterval(() => void poll(), getPollIntervalMs());
    const syncTimer = window.setInterval(() => {
      const nextMs = getPollIntervalMs();
      if (nextMs !== currentMs) {
        currentMs = nextMs;
        window.clearInterval(timer);
        timer = window.setInterval(() => void poll(), currentMs);
      }
    }, 3000);
    return () => {
      live = false;
      window.clearInterval(timer);
      window.clearInterval(syncTimer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      if (unlisten) unlisten();
    };
  }, [refresh, status?.mcpUrl, status?.localRunning, status?.deepseekRunning]);

  const markPageSwitched = useCallback(() => {
    userSwitchedPage.current = true;
  }, []);

  return {
    wizardStep,
    setWizardStep,
    webFolder,
    setWebFolder,
    localFolder,
    setLocalFolder,
    deepseekFolder,
    setDeepseekFolder,
    recentFolders,
    setRecentFolders,
    rememberFolders,
    setRememberFolders,
    tailscaleEngine,
    setTailscaleEngine,
    tailscaleHostname,
    setTailscaleHostname,
    tailscaleAuthKey,
    setTailscaleAuthKey,
    localPort,
    setLocalPort,
    deepseekPort,
    setDeepseekPort,
    extensionOrigin,
    setExtensionOrigin,
    deepseekExtensionOrigin,
    setDeepseekExtensionOrigin,
    permissionLevel,
    setPermissionLevel,
    localPermissionLevel,
    setLocalPermissionLevel,
    deepseekPermissionLevel,
    setDeepseekPermissionLevel,
    shellEnabledByChannel,
    setShellEnabledByChannel,
    allowListFiles,
    setAllowListFiles,
    wakeOnApproval,
    setWakeOnApproval,
    autoStart,
    setAutoStart,
    localAutoStart,
    setLocalAutoStart,
    deepseekAutoStart,
    setDeepseekAutoStart,
    presets,
    setPresets,
    status,
    idleLogs,
    localIdleLogs,
    deepseekIdleLogs,
    statusUnavailable,
    nowMs,
    refresh,
    applySavedConfig,
    markPageSwitched,
    initialPageUsed: hasInitialPage,
    currentPageFlag: (next: WebBridgePage) => {
      void next;
      userSwitchedPage.current = true;
    },
  };
}
