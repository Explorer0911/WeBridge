import {
  type PermissionLevel,
  type PresetCommand,
  type TailscaleEngine,
  type WebBridgePage,
  type WebBridgeStatus,
  bridgeChannelForPage,
  bridgeChannelNames,
  channelSlot,
  collapseCompletedStartLogs,
  isToolCallLog,
} from "../components/webBridgeTypes";
import type { ActivityFeedEntry } from "../components/WeBridgeActivityAndApprovals";

export function useChannelProjection(params: {
  page: WebBridgePage;
  status: WebBridgeStatus | null;
  webFolder: string;
  localFolder: string;
  deepseekFolder: string;
  recentFolders: string[];
  rememberFolders: boolean;
  tailscaleEngine: TailscaleEngine;
  tailscaleHostname: string;
  localPort: string;
  deepseekPort: string;
  permissionLevel: PermissionLevel;
  localPermissionLevel: PermissionLevel;
  deepseekPermissionLevel: PermissionLevel;
  shellEnabledByChannel: { web: boolean; local: boolean; deepSeek: boolean };
  autoStart: boolean;
  localAutoStart: boolean;
  deepseekAutoStart: boolean;
  presets: PresetCommand[];
}) {
  const {
    page,
    status,
    webFolder,
    localFolder,
    deepseekFolder,
    recentFolders,
    rememberFolders,
    tailscaleEngine,
    tailscaleHostname,
    localPort,
    deepseekPort,
    permissionLevel,
    localPermissionLevel,
    deepseekPermissionLevel,
    shellEnabledByChannel,
    autoStart,
    localAutoStart,
    deepseekAutoStart,
    presets,
  } = params;

  const channel = bridgeChannelForPage[page];
  const webPendingCount = (status?.pendingOAuth?.length ?? 0) + (status?.pending?.length ?? 0);
  const localPendingCount = status?.localPending?.length ?? 0;
  const deepseekPendingCount = status?.deepseekPending?.length ?? 0;
  const pendingTotal =
    channel === "web"
      ? webPendingCount
      : channel === "local"
        ? localPendingCount
        : deepseekPendingCount;

  const localSlot = channelSlot(status, "local");
  const deepseekSlot = channelSlot(status, "deepSeek");
  const currentWebFolder = status?.folder ?? webFolder;
  const currentLocalFolder = status?.localFolder ?? (status?.folder || localFolder);
  const currentDeepseekFolder = deepseekSlot.folder ?? (status?.folder || deepseekFolder);
  const deepseekPermission = deepseekSlot.permissionLevel ?? deepseekPermissionLevel;
  const deepseekAutoStartFlag = deepseekSlot.autoStart ?? deepseekAutoStart;
  const fixedDeepseekPort = deepseekPort.trim() === "" ? 0 : Number(deepseekPort);
  const invalidDeepseekPort =
    deepseekPort.trim() !== "" &&
    (!/^\d+$/.test(deepseekPort.trim()) ||
      !Number.isInteger(fixedDeepseekPort) ||
      fixedDeepseekPort < 1 ||
      fixedDeepseekPort > 65535);
  const deepseekUrl = deepseekSlot.mcpUrl ?? null;
  const deepseekRunning = Boolean(deepseekSlot.running ?? deepseekUrl);
  const isDeepSeek = channel === "deepSeek";
  const loopbackSlot = isDeepSeek ? deepseekSlot : localSlot;
  const loopbackChannel: "local" | "deepSeek" = isDeepSeek ? "deepSeek" : "local";
  const loopbackLabel = bridgeChannelNames[loopbackChannel];
  const loopbackFolder = isDeepSeek ? currentDeepseekFolder : currentLocalFolder;
  const selectedFolder = channel === "web" ? currentWebFolder : loopbackFolder;
  const workspaceLabel = "工作目录";
  const folderPath = selectedFolder.replace(/[\\/]+$/, "") || selectedFolder;
  const parentEnd = Math.max(folderPath.lastIndexOf("\\"), folderPath.lastIndexOf("/")) + 1;
  const folderParent = folderPath.slice(0, parentEnd);
  const projectName = folderPath.slice(parentEnd) || folderPath;
  const savedFolders = status?.recentFolders ?? recentFolders;
  const rememberSelectedFolders = status?.rememberFolders ?? rememberFolders;
  const webPermission = status?.permissionLevel ?? permissionLevel;
  const localPermission = localSlot.permissionLevel ?? localPermissionLevel;
  const currentPerm: PermissionLevel =
    channel === "web" ? webPermission : channel === "local" ? localPermission : deepseekPermission;
  const currentShellEnabled =
    (channel === "web" ? status?.shellEnabled : loopbackSlot.shellEnabled) ??
    shellEnabledByChannel[channel];
  const webAutoStart = status?.autoStart ?? autoStart;
  const studioAutoStart = localSlot.autoStart ?? localAutoStart;
  const currentAutoStart =
    channel === "web" ? webAutoStart : isDeepSeek ? deepseekAutoStartFlag : studioAutoStart;
  const currentPresets = status?.presets ?? presets;
  const nodeHostname = tailscaleHostname.trim().toLowerCase();
  const invalidHostname = !/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(nodeHostname);
  const fixedPort = localPort.trim() === "" ? 0 : Number(localPort);
  const invalidLocalPort =
    localPort.trim() !== "" &&
    (!/^\d+$/.test(localPort.trim()) ||
      !Number.isInteger(fixedPort) ||
      fixedPort < 1 ||
      fixedPort > 65535);

  const webRunning = Boolean(status && (status.webRunning ?? status.tunnel.mode === "tailscale"));
  const webTunnel = webRunning ? status?.tunnel : null;
  const webUrl = webRunning ? status?.mcpUrl : null;
  const localUrl = status?.localMcpUrl ?? (status?.tunnel.mode === "local" ? status.mcpUrl : null);
  const localRunning = status?.localRunning ?? Boolean(localUrl);
  const loopbackRunning = isDeepSeek ? deepseekRunning : localRunning;
  const loopbackUrl = isDeepSeek ? deepseekUrl : localUrl;
  const loopbackPort = isDeepSeek ? deepseekPort : localPort;
  const invalidLoopbackPort = isDeepSeek ? invalidDeepseekPort : invalidLocalPort;
  const loopbackGuide = isDeepSeek ? status?.deepseekGuide : status?.localGuide;
  const pendingOAuth = status?.pendingOAuth ?? [];
  const approvedClients = status?.approvedClients ?? [];
  const pendingFiles = (channel === "web" ? status?.pending : loopbackSlot.pending) ?? [];
  const presetTasks = (channel === "web" ? status?.presetTasks : loopbackSlot.presetTasks) ?? [];
  const recentChanges =
    (channel === "web" ? status?.recentChanges : loopbackSlot.recentChanges) ?? [];
  const logs = (channel === "web" ? status?.logs : loopbackSlot.logs) ?? [];
  const visibleLogs = collapseCompletedStartLogs(logs);
  const activity: ActivityFeedEntry[] = [
    ...visibleLogs.flatMap((log, index) =>
      isToolCallLog(log.message) ? [{ kind: "tool" as const, at: log.tsMs, log, index }] : [],
    ),
    ...recentChanges.map((change) => ({
      kind: "change" as const,
      at: change.createdAtMs,
      change,
    })),
  ].sort((a, b) => b.at - a.at);

  const webDotClass = !webRunning
    ? "status-unknown"
    : webTunnel?.state === "ready"
      ? "status-ready"
      : webTunnel?.state === "error"
        ? "status-fault"
        : "status-starting";

  const webConnected = webRunning && webTunnel?.state === "ready";
  const webConnecting =
    webRunning &&
    (webTunnel?.state === "starting" ||
      webTunnel?.state === "reconnecting" ||
      webTunnel?.state === "needs_login");
  const webStatusTitle = !webRunning
    ? `${bridgeChannelNames.web} 桥接未启动`
    : webTunnel?.state === "ready"
      ? `${bridgeChannelNames.web} 桥接已就绪`
      : webTunnel?.state === "needs_login"
        ? "需要登录 Tailscale"
        : webTunnel?.state === "error"
          ? "Web 桥接连接异常"
          : webTunnel?.state === "reconnecting"
            ? "正在重连隧道…"
            : "正在启动 Web 桥接…";

  return {
    channel,
    webPendingCount,
    localPendingCount,
    deepseekPendingCount,
    pendingTotal,
    currentWebFolder,
    currentLocalFolder,
    currentDeepseekFolder,
    deepseekRunning,
    isDeepSeek,
    loopbackChannel,
    loopbackLabel,
    loopbackFolder,
    selectedFolder,
    workspaceLabel,
    folderParent,
    projectName,
    savedFolders,
    rememberSelectedFolders,
    webPermission,
    localPermission,
    deepseekPermission,
    currentPerm,
    currentShellEnabled,
    webAutoStart,
    studioAutoStart,
    deepseekAutoStartFlag,
    currentAutoStart,
    currentPresets,
    nodeHostname,
    invalidHostname,
    fixedPort,
    fixedDeepseekPort,
    invalidLocalPort,
    invalidDeepseekPort,
    webRunning,
    webTunnel,
    webUrl,
    localRunning,
    loopbackRunning,
    loopbackUrl,
    loopbackPort,
    invalidLoopbackPort,
    loopbackGuide,
    pendingOAuth,
    approvedClients,
    pendingFiles,
    presetTasks,
    recentChanges,
    activity,
    webDotClass,
    webConnected,
    webConnecting,
    webStatusTitle,
  };
}
