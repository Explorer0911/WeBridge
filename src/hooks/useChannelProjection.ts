import type { ChannelMatrix, ChannelSnapshot } from "./useChannelMatrix";
import { permissionFromChannel } from "./channelActions";
import {
  type PermissionLevel,
  type WebBridgePage,
  type WebBridgeStatus,
  bridgeChannelForPage,
  bridgeChannelNames,
  channelSlot,
  collapseCompletedStartLogs,
  isToolCallLog,
} from "../components/webBridgeTypes";
import type { ActivityFeedEntry } from "../components/WeBridgeActivityAndApprovals";

export function useChannelProjection({ page, matrix, status, tailscaleHostname, localPort, deepseekPort }: {
  page: WebBridgePage;
  matrix?: ChannelMatrix;
  status: WebBridgeStatus | null; // Only for initial/static page fixtures.
  tailscaleHostname: string;
  localPort: string;
  deepseekPort: string;
}) {
  const channel = bridgeChannelForPage[page];
  const web = matrix?.channels.gemini_web;
  const local = matrix?.channels.google_studio;
  const deepseek = matrix?.channels.deepseek_web;
  const localSlot = channelSlot(status, "local");
  const deepseekSlot = channelSlot(status, "deepSeek");
  const current = channel === "web" ? web : channel === "local" ? local : deepseek;
  const webPendingCount = web ? (web.web_connection?.pending_oauth.length ?? 0) + web.pending.length : (status?.pendingOAuth?.length ?? 0) + (status?.pending?.length ?? 0);
  const localPendingCount = local?.pending.length ?? status?.localPending?.length ?? 0;
  const deepseekPendingCount = deepseek?.pending.length ?? status?.deepseekPending?.length ?? 0;
  const pendingTotal = channel === "web" ? webPendingCount : channel === "local" ? localPendingCount : deepseekPendingCount;
  const folder = (snapshot: ChannelSnapshot | undefined, fallback: string | undefined) => snapshot ? snapshot.workspace_path ?? "" : fallback ?? "";
  const currentWebFolder = folder(web, status?.folder);
  const currentLocalFolder = folder(local, status?.localFolder ?? status?.folder);
  const currentDeepseekFolder = folder(deepseek, status?.deepseekFolder ?? status?.folder);
  const fixedDeepseekPort = deepseekPort.trim() === "" ? 0 : Number(deepseekPort);
  const invalidDeepseekPort =
    deepseekPort.trim() !== "" &&
    (!/^\d+$/.test(deepseekPort.trim()) ||
      !Number.isInteger(fixedDeepseekPort) ||
      fixedDeepseekPort < 1 ||
      fixedDeepseekPort > 65535);
  const deepseekUrl = deepseek ? deepseek.mcp_url : deepseekSlot.mcpUrl ?? null;
  const deepseekRunning = deepseek?.running ?? Boolean(deepseekSlot.running ?? deepseekUrl);
  const isDeepSeek = channel === "deepSeek";
  const loopbackSlot = isDeepSeek ? deepseekSlot : localSlot;
  const loopbackSnapshot = isDeepSeek ? deepseek : local;
  const loopbackChannel = isDeepSeek ? "deepSeek" as const : "local" as const;
  const loopbackLabel = bridgeChannelNames[loopbackChannel];
  const loopbackFolder = isDeepSeek ? currentDeepseekFolder : currentLocalFolder;
  const selectedFolder = channel === "web" ? currentWebFolder : loopbackFolder;
  const savedFolders = matrix?.global_defaults.recent_folders ?? status?.recentFolders ?? [];
  const rememberSelectedFolders = matrix?.global_defaults.remember_folders ?? status?.rememberFolders ?? true;
  const currentPerm: PermissionLevel = current ? permissionFromChannel[current.config.permission_level] : (channel === "web" ? status?.permissionLevel : loopbackSlot.permissionLevel ?? status?.permissionLevel) ?? "autoRead";
  const currentShellEnabled = current?.config.shell_enabled ?? (channel === "web" ? status?.shellEnabled : loopbackSlot.shellEnabled) ?? true;
  const currentShellAutoApprove = Boolean((current?.config.shell_auto_approve ?? (channel === "web" ? status?.shellAutoApprove : loopbackSlot.shellAutoApprove)) && currentShellEnabled && currentPerm === "directReadWrite");
  const currentAutoStart = current?.config.autostart ?? (channel === "web" ? status?.autoStart : loopbackSlot.autoStart) ?? false;
  const currentPresets = matrix?.shared_settings.presets ?? status?.presets ?? [];
  const nodeHostname = tailscaleHostname.trim().toLowerCase();
  const invalidHostname = !/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(nodeHostname);
  const fixedPort = localPort.trim() === "" ? 0 : Number(localPort);
  const invalidLocalPort =
    localPort.trim() !== "" &&
    (!/^\d+$/.test(localPort.trim()) ||
      !Number.isInteger(fixedPort) ||
      fixedPort < 1 ||
      fixedPort > 65535);

  const webRunning = web?.running ?? Boolean(status && (status.webRunning ?? status.tunnel.mode === "tailscale"));
  const webTunnel = webRunning ? (web ? web.web_connection?.tunnel : status?.tunnel) : null;
  const webUrl = webRunning ? (web ? web.mcp_url : status?.mcpUrl) : null;
  const localUrl = local ? local.mcp_url : status?.localMcpUrl ?? (status?.tunnel.mode === "local" ? status.mcpUrl : null);
  const localRunning = local?.running ?? status?.localRunning ?? Boolean(localUrl);
  const loopbackRunning = isDeepSeek ? deepseekRunning : localRunning;
  const loopbackUrl = isDeepSeek ? deepseekUrl : localUrl;
  const loopbackPort = isDeepSeek ? deepseekPort : localPort;
  const invalidLoopbackPort = isDeepSeek ? invalidDeepseekPort : invalidLocalPort;
  const loopbackGuide = loopbackSnapshot ? loopbackSnapshot.loopback_guide : isDeepSeek ? status?.deepseekGuide : status?.localGuide;
  const pendingOAuth = web ? web.web_connection?.pending_oauth ?? [] : status?.pendingOAuth ?? [];
  const approvedClients = web ? web.web_connection?.approved_clients ?? [] : status?.approvedClients ?? [];
  const pendingFiles = current?.pending ?? (channel === "web" ? status?.pending : loopbackSlot.pending) ?? [];
  const presetTasks = current?.preset_tasks ?? (channel === "web" ? status?.presetTasks : loopbackSlot.presetTasks) ?? [];
  const recentChanges = current?.recent_changes ?? (channel === "web" ? status?.recentChanges : loopbackSlot.recentChanges) ?? [];
  const logs = current?.logs ?? (channel === "web" ? status?.logs : loopbackSlot.logs) ?? [];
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
    savedFolders,
    rememberSelectedFolders,
    currentPerm,
    currentShellEnabled,
    currentShellAutoApprove,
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
    activity,
    webDotClass,
    webConnected,
    webConnecting,
    webStatusTitle,
  };
}
