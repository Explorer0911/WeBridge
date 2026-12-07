import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { normalizeExtensionInput } from "../components/SetupWizard";
import {
  bridgeChannelNames,
  type BridgeChannel,
  type PermissionLevel,
  type PresetCommand,
  type SavedConfig,
  type StaticClientCreds,
  type TailscaleEngine,
  type TunnelSnapshot,
  type WebBridgeModal,
} from "../components/webBridgeTypes";

export function useBridgeActions(params: {
  channel: BridgeChannel;
  isDeepSeek: boolean;
  wizardStep: number | null;
  setWizardStep: (step: number | null) => void;
  setActiveModal: (modal: WebBridgeModal) => void;
  setMessage: (text: string, isError?: boolean) => void;
  refresh: (isLive?: () => boolean) => Promise<void>;
  markPageSwitched: () => void;
  currentWebFolder: string;
  currentLocalFolder: string;
  currentDeepseekFolder: string;
  tailscaleEngine: TailscaleEngine;
  invalidHostname: boolean;
  invalidLocalPort: boolean;
  invalidDeepseekPort: boolean;
  webRunning: boolean;
  webTunnel: TunnelSnapshot | null | undefined;
  loopbackRunning: boolean;
  loopbackUrl: string | null | undefined;
  fixedPort: number;
  fixedDeepseekPort: number;
  loopbackGuide: { rejectedOrigin?: string | null; receivedRequest: boolean } | null | undefined;
  nodeHostname: string;
  tailscaleAuthKey: string;
  setTailscaleAuthKey: (value: string) => void;
  webPermission: PermissionLevel;
  localPermission: PermissionLevel;
  deepseekPermission: PermissionLevel;
  allowListFiles: boolean;
  wakeOnApproval: boolean;
  webAutoStart: boolean;
  studioAutoStart: boolean;
  deepseekAutoStartFlag: boolean;
  rememberSelectedFolders: boolean;
  extensionOrigin: string;
  deepseekExtensionOrigin: string;
  setWebFolder: (value: string) => void;
  setLocalFolder: (value: string) => void;
  setDeepseekFolder: (value: string) => void;
  setRecentFolders: (value: string[]) => void;
  setExtensionOrigin: (value: string) => void;
  setDeepseekExtensionOrigin: (value: string) => void;
  setPermissionLevel: (value: PermissionLevel) => void;
  setLocalPermissionLevel: (value: PermissionLevel) => void;
  setDeepseekPermissionLevel: (value: PermissionLevel) => void;
  setPresets: (value: PresetCommand[]) => void;
}) {
  const {
    channel,
    isDeepSeek,
    wizardStep,
    setWizardStep,
    setActiveModal,
    setMessage,
    refresh,
    markPageSwitched,
    currentWebFolder,
    currentLocalFolder,
    currentDeepseekFolder,
    tailscaleEngine,
    invalidHostname,
    invalidLocalPort,
    invalidDeepseekPort,
    webRunning,
    webTunnel,
    loopbackRunning,
    loopbackUrl,
    fixedPort,
    fixedDeepseekPort,
    loopbackGuide,
    nodeHostname,
    tailscaleAuthKey,
    setTailscaleAuthKey,
    webPermission,
    localPermission,
    deepseekPermission,
    allowListFiles,
    wakeOnApproval,
    webAutoStart,
    studioAutoStart,
    deepseekAutoStartFlag,
    rememberSelectedFolders,
    extensionOrigin,
    deepseekExtensionOrigin,
    setWebFolder,
    setLocalFolder,
    setDeepseekFolder,
    setRecentFolders,
    setExtensionOrigin,
    setDeepseekExtensionOrigin,
    setPermissionLevel,
    setLocalPermissionLevel,
    setDeepseekPermissionLevel,
    setPresets,
  } = params;

  const [busy, setBusy] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [staticCreds, setStaticCreds] = useState<StaticClientCreds | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const run = useCallback(
    async (operation: () => Promise<unknown>) => {
      setBusy(true);
      setMessage("");
      try {
        await operation();
        await refresh();
      } catch (error) {
        setMessage(String(error), true);
        await refresh().catch(() => undefined);
      } finally {
        setBusy(false);
      }
    },
    [refresh, setMessage],
  );

  const startBridge = useCallback(
    async (
      target: BridgeChannel,
      {
        replaceRunning = true,
        extensionOverride,
      }: { replaceRunning?: boolean; extensionOverride?: string } = {},
    ) => {
      const targetFolder =
        target === "web"
          ? currentWebFolder
          : target === "local"
            ? currentLocalFolder
            : currentDeepseekFolder;
      if (!targetFolder.trim()) {
        if (wizardStep === null) setActiveModal("projects");
        setMessage("请先选择一个工作目录", true);
        return false;
      }
      if (target === "web" && tailscaleEngine === "embedded" && invalidHostname) {
        if (wizardStep === null) setActiveModal("settings");
        setMessage("节点名称格式无效，请在设置中修改", true);
        return false;
      }
      if (target === "local" && invalidLocalPort) {
        if (wizardStep === null) setActiveModal("settings");
        setMessage("本机端口格式无效，请在设置中修改", true);
        return false;
      }
      if (target === "deepSeek" && invalidDeepseekPort) {
        if (wizardStep === null) setActiveModal("settings");
        setMessage("本机端口格式无效，请在设置中修改", true);
        return false;
      }
      if (target === "web" && webRunning && replaceRunning) {
        await invoke("gemini_web_stop", { channel: "web" });
        setStaticCreds(null);
      }

      const authKey =
        target === "web" && tailscaleEngine === "embedded" ? tailscaleAuthKey.trim() : "";
      if (target === "web") setTailscaleAuthKey("");
      await invoke("gemini_web_start", {
        channel: target,
        config: {
          folder: currentWebFolder,
          localFolder: currentLocalFolder,
          deepseekFolder: currentDeepseekFolder,
          tunnelMode: target === "web" ? "tailscale" : "local",
          tailscaleEngine,
          tailscaleHostname: nodeHostname,
          tailscaleAuthKey: authKey || null,
          permissionLevel: webPermission,
          localPermissionLevel: localPermission,
          deepseekPermissionLevel: deepseekPermission,
          allowListFiles,
          wakeOnApproval,
          autoStart: webAutoStart,
          localAutoStart: studioAutoStart,
          deepseekAutoStart: deepseekAutoStartFlag,
          rememberFolders: rememberSelectedFolders,
          localPort: target === "local" ? fixedPort : undefined,
          deepseekPort: target === "deepSeek" ? fixedDeepseekPort : undefined,
          extensionOrigin:
            (target === "local"
              ? normalizeExtensionInput(extensionOverride ?? extensionOrigin)
              : normalizeExtensionInput(extensionOrigin)) || null,
          deepseekExtensionOrigin:
            (target === "deepSeek"
              ? normalizeExtensionInput(extensionOverride ?? deepseekExtensionOrigin)
              : normalizeExtensionInput(deepseekExtensionOrigin)) || null,
        },
      });
      return true;
    },
    [
      allowListFiles,
      currentDeepseekFolder,
      currentLocalFolder,
      currentWebFolder,
      deepseekExtensionOrigin,
      deepseekPermission,
      deepseekAutoStartFlag,
      extensionOrigin,
      fixedDeepseekPort,
      fixedPort,
      invalidDeepseekPort,
      invalidHostname,
      invalidLocalPort,
      localPermission,
      nodeHostname,
      rememberSelectedFolders,
      setActiveModal,
      setMessage,
      setTailscaleAuthKey,
      studioAutoStart,
      tailscaleAuthKey,
      tailscaleEngine,
      wakeOnApproval,
      webAutoStart,
      webPermission,
      webRunning,
      wizardStep,
    ],
  );

  const openWizard = useCallback(() => {
    markPageSwitched();
    setMessage("");
    setWizardStep(2);
  }, [markPageSwitched, setMessage, setWizardStep]);

  const changeWizardStep = useCallback(
    (step: number) => {
      setMessage("");
      setWizardStep(step);
    },
    [setMessage, setWizardStep],
  );

  const finishWizard = useCallback(async () => {
    markPageSwitched();
    await invoke("gemini_web_complete_onboarding");
    setStaticCreds(null);
    setWizardStep(null);
  }, [markPageSwitched, setWizardStep]);

  const startWizardConnection = useCallback(
    async (retry = false) => {
      if (channel === "web") {
        if (webRunning && !retry) {
          changeWizardStep(3);
          return;
        }
      } else if (loopbackRunning && loopbackUrl) {
        const configuredPort = isDeepSeek ? fixedDeepseekPort : fixedPort;
        if (!retry && configuredPort !== 0 && Number(new URL(loopbackUrl).port) === configuredPort) {
          changeWizardStep(3);
          return;
        }
        await invoke("gemini_web_stop", { channel });
      }
      if ((await startBridge(channel)) && !retry) changeWizardStep(3);
    },
    [
      changeWizardStep,
      channel,
      fixedDeepseekPort,
      fixedPort,
      isDeepSeek,
      loopbackRunning,
      loopbackUrl,
      startBridge,
      webRunning,
    ],
  );

  const trustWizardExtension = useCallback(
    async (origin: string) => {
      if (channel === "web" || origin !== loopbackGuide?.rejectedOrigin) {
        throw new Error("扩展来源已变化，请核对后重试。");
      }
      await invoke("gemini_web_stop", { channel });
      if (await startBridge(channel, { extensionOverride: origin })) {
        (channel === "local" ? setExtensionOrigin : setDeepseekExtensionOrigin)(origin);
        setMessage("已信任显示的扩展来源，请在浏览器扩展中重新连接。");
      }
    },
    [
      channel,
      loopbackGuide?.rejectedOrigin,
      setDeepseekExtensionOrigin,
      setExtensionOrigin,
      setMessage,
      startBridge,
    ],
  );

  const changePermission = useCallback(
    async (mode: PermissionLevel) => {
      const message = await invoke<string>("gemini_web_set_permission", {
        permissionLevel: mode,
        channel,
      });
      (channel === "web"
        ? setPermissionLevel
        : channel === "local"
          ? setLocalPermissionLevel
          : setDeepseekPermissionLevel)(mode);
      setMessage(message);
    },
    [
      channel,
      setDeepseekPermissionLevel,
      setLocalPermissionLevel,
      setMessage,
      setPermissionLevel,
    ],
  );

  const createStaticClient = useCallback(async (name: string, redirectUri: string) => {
    const credentials = await invoke<StaticClientCreds>(
      "gemini_web_oauth_create_static_client",
      { name, redirectUri },
    );
    setStaticCreds(credentials);
  }, []);

  const stopBridge = useCallback(
    async (target: BridgeChannel) => {
      await invoke("gemini_web_stop", { channel: target });
      if (target === "web") setStaticCreds(null);
      setMessage(
        target === "web"
          ? "已停止 Web 桥接。"
          : `已停止 ${bridgeChannelNames[target]} 本机直连。`,
      );
    },
    [setMessage],
  );

  const resetEmbeddedTailscale = useCallback(async () => {
    await invoke("gemini_web_stop", { channel: "web" });
    setStaticCreds(null);
    return invoke<boolean>("gemini_web_tailscale_reset");
  }, []);

  const requestTailscaleReauthorization = useCallback(() => {
    if (webTunnel?.state === "needs_login" && webTunnel.authUrl) {
      const url = webTunnel.authUrl;
      void run(() => invoke<void>("gemini_web_open_url", { url }));
      return;
    }
    if (!currentWebFolder.trim()) {
      setActiveModal("projects");
      setMessage("请先选择一个工作目录", true);
      return;
    }
    if (invalidHostname) {
      setActiveModal("settings");
      setMessage("节点名称格式无效，请在设置中修改", true);
      return;
    }
    setMessage("");
    setActiveModal("reauthorize");
  }, [
    currentWebFolder,
    invalidHostname,
    run,
    setActiveModal,
    setMessage,
    webTunnel?.authUrl,
    webTunnel?.state,
  ]);

  const selectFolder = useCallback(
    async (target: string) => {
      const message = await invoke<string>("gemini_web_set_folder", {
        folder: target,
        channel,
      });
      (channel === "web"
        ? setWebFolder
        : channel === "local"
          ? setLocalFolder
          : setDeepseekFolder)(target);
      const saved = await invoke<SavedConfig>("gemini_web_load_config");
      setRecentFolders(saved.recentFolders ?? []);
      setMessage(message);
    },
    [channel, setDeepseekFolder, setLocalFolder, setMessage, setRecentFolders, setWebFolder],
  );

  const chooseOtherFolder = useCallback(async () => {
    const chosen = await invoke<string | null>("gemini_web_choose_folder");
    if (!chosen) return;
    await selectFolder(chosen);
  }, [selectFolder]);

  const saveFolder = useCallback(
    async (path: string) => {
      setRecentFolders(await invoke<string[]>("gemini_web_save_folder", { folder: path }));
      setMessage("已记住当前目录");
    },
    [setMessage, setRecentFolders],
  );

  const removeFolder = useCallback(
    async (path: string) => {
      setRecentFolders(
        await invoke<string[]>("gemini_web_remove_saved_folder", { folder: path }),
      );
    },
    [setRecentFolders],
  );

  const saveExtensionOrigin = useCallback(
    async (target: "local" | "deepSeek", nextOrigin: string) => {
      const normalized = normalizeExtensionInput(nextOrigin);
      if (target === "local") {
        setExtensionOrigin(normalized);
      } else {
        setDeepseekExtensionOrigin(normalized);
      }
      if (loopbackRunning) {
        await invoke("gemini_web_stop", { channel: target });
        await startBridge(target, { extensionOverride: normalized });
        setMessage(
          `已更新 ${bridgeChannelNames[target]} 扩展来源并自动重启本机直连。`,
        );
      } else {
        setMessage(
          `已更新 ${bridgeChannelNames[target]} 扩展来源，下次启动直连时生效。`,
        );
      }
    },
    [
      loopbackRunning,
      setDeepseekExtensionOrigin,
      setExtensionOrigin,
      setMessage,
      startBridge,
    ],
  );

  const savePresets = useCallback(
    async (next: PresetCommand[]) => {
      const res = await invoke<string>("gemini_web_set_presets", { presets: next });
      setPresets(next);
      setMessage(res);
    },
    [setMessage, setPresets],
  );

  const copyText = useCallback(
    async (text: string, key = "default") => {
      try {
        await navigator.clipboard.writeText(text);
        if (copyTimerRef.current !== null) {
          window.clearTimeout(copyTimerRef.current);
        }
        setCopiedKey(key);
        copyTimerRef.current = window.setTimeout(() => {
          setCopiedKey((current) => (current === key ? null : current));
          copyTimerRef.current = null;
        }, 1800);
      } catch {
        setMessage("复制失败，请手动选中地址复制", true);
      }
    },
    [setMessage],
  );

  const copyConnection = useCallback(
    async (url: string, tokenOnly = false, target: BridgeChannel = channel, key = "connection") => {
      if (target === "web") {
        await copyText(url, key);
        return;
      }
      try {
        const connection = await invoke<{
          authenticatedUrl: string;
          token: string;
        }>("gemini_web_loopback_connection", { channel: target });
        if (tokenOnly) {
          await navigator.clipboard.writeText(connection.token);
          setMessage("已复制本机 Bearer 口令");
        } else {
          await copyText(connection.authenticatedUrl, key);
        }
      } catch (error) {
        setMessage(String(error), true);
      }
    },
    [channel, copyText, setMessage],
  );

  return {
    busy,
    copiedKey,
    staticCreds,
    setStaticCreds,
    run,
    startBridge,
    openWizard,
    changeWizardStep,
    finishWizard,
    startWizardConnection,
    trustWizardExtension,
    changePermission,
    createStaticClient,
    stopBridge,
    resetEmbeddedTailscale,
    requestTailscaleReauthorization,
    selectFolder,
    chooseOtherFolder,
    saveFolder,
    removeFolder,
    saveExtensionOrigin,
    savePresets,
    copyText,
    copyConnection,
  };
}
