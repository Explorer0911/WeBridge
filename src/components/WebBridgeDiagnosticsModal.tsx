import { WebBridgeDialog, type WebBridgeNotice } from "./WebBridgeDialog";
import { useState } from "react";
import { diagnosticRows } from "./connectionDiagnostics";
import { channelNames, channelIds, type ChannelMatrix, type ChannelSnapshot } from "../hooks/useChannelMatrix";
import {
  type BridgeChannel,
  type LogEntry,
  type WebBridgeStatus,
  bridgeChannelNames,
  formatLogTime,
  isToolCallLog,
} from "./webBridgeTypes";

type LogChannel = BridgeChannel | "gptChat";
type LogFilter = LogChannel | "all";

const diagChannelNames: Record<LogChannel, string> = {
  ...bridgeChannelNames,
  gptChat: "GPT Chat",
};

type Props = {
  matrix?: ChannelMatrix;
  status: WebBridgeStatus | null;
  gptSnapshot?: ChannelSnapshot;
  idleLogs: LogEntry[];
  localIdleLogs?: LogEntry[];
  deepseekIdleLogs?: LogEntry[];
  statusUnavailable: boolean;
  busy: boolean;
  copiedKey: string | null;
  onCopyEndpoint: (url: string, channel: BridgeChannel, tokenOnly?: boolean) => void;
  onCopyGptValue?: (value: string, key: string) => void;
  onCopyGptToken?: () => void;
  onClearLogs: (channel: LogFilter) => void;
  notice: WebBridgeNotice;
  onClose: () => void;
};

export function WebBridgeDiagnosticsModal({
  matrix,
  status,
  gptSnapshot: legacyGpt,
  idleLogs,
  localIdleLogs = [],
  deepseekIdleLogs = [],
  statusUnavailable,
  busy,
  copiedKey,
  onCopyEndpoint,
  onCopyGptValue,
  onCopyGptToken,
  onClearLogs,
  notice,
  onClose,
}: Props) {
  const [toolsOnly, setToolsOnly] = useState(false);
  const [filter, setFilter] = useState<LogFilter>("all");

  const web = matrix?.channels.gemini_web;
  const gptSnapshot = matrix?.channels.gpt_chat ?? legacyGpt;
  const webRunning = web?.running ?? (status?.webRunning ?? status?.tunnel.mode === "tailscale");
  const webTunnel = web?.web_connection?.tunnel ?? status?.tunnel;
  const webPort = web?.port ?? status?.port;
  const webUrl = web?.mcp_url ?? status?.mcpUrl;
  const webEngine = matrix?.shared_settings.tailscale_engine ?? status?.tailscaleEngine;
  const localUrl = matrix?.channels.google_studio?.mcp_url ?? status?.localMcpUrl ?? (status?.tunnel.mode === "local" ? status.mcpUrl : null);
  const deepseekUrl = matrix?.channels.deepseek_web?.mcp_url ?? status?.deepseekMcpUrl;
  const gptRunning = Boolean(gptSnapshot?.enabled && gptSnapshot.status !== "stopped");
  const gptUrl = gptSnapshot?.mcp_url ?? null;
  const gptTunnelId = gptSnapshot?.config.tunnel_id ?? null;
  const hasAnyConnection = Boolean(webRunning || localUrl || deepseekUrl || gptRunning || gptTunnelId || gptUrl);

  const logs = (matrix ? channelIds.flatMap((id) => {
    const channel: LogChannel = id === 'gemini_web' ? 'web' : id === 'google_studio' ? 'local' : id === 'deepseek_web' ? 'deepSeek' : 'gptChat';
    return (matrix.channels[id]?.logs ?? []).map((entry) => ({ ...entry, channel }));
  }) : [
    ...(status?.logs ?? idleLogs).map((entry) => ({ ...entry, channel: "web" as LogChannel })),
    ...(status?.localLogs ?? localIdleLogs).map((entry) => ({ ...entry, channel: "local" as LogChannel })),
    ...(status?.deepseekLogs ?? deepseekIdleLogs).map((entry) => ({ ...entry, channel: "deepSeek" as LogChannel })),
    ...(gptSnapshot?.logs ?? []).map((entry) => ({ ...entry, channel: "gptChat" as LogChannel })),
  ]).filter((entry) => filter === "all" || entry.channel === filter);

  const visibleLogs = logs
    .filter((entry) => !toolsOnly || isToolCallLog(entry.message))
    .sort((a, b) => b.tsMs - a.tsMs);

  return (
    <WebBridgeDialog title="诊断" titleId="wb-diag-title" closeLabel="关闭" notice={notice} onClose={onClose}>
      <section className="wb-setting-group">
        <div className="wb-setting-title">连接状态</div>
        {statusUnavailable && (
          <p className="wb-detail" role="status">暂时无法确认本地桥接状态，正在重试查询。</p>
        )}
        {matrix && (
          <div className="wb-diag-grid" aria-label="分层连接诊断">
            <p className="wb-muted wb-small">以下为本次运行的被动观测记录，不代表平台仍在线。无通信时不会主动探测。</p>
            {channelIds.map((id) => {
              const d = matrix.channels[id]?.diagnostics;
              return d ? <details key={id} open={id === matrix.focused_channel ? true : undefined}>
                <summary>{channelNames[id]} · {d.listener === "listening" ? "监听中" : d.listener === "fault" ? "异常" : "未启动"}</summary>
                <div className="wb-diag-grid">{diagnosticRows(d).map(([label, value]) => <div className="wb-diag-row" key={label}><span className="label">{label}</span><span className="value">{value}</span></div>)}</div>
              </details> : null;
            })}
          </div>
        )}
        {hasAnyConnection ? (
          <div className="wb-diag-grid">
            {webRunning && webTunnel && (
              <>
                <div className="wb-diag-row">
                  <span className="label">Web 隧道</span>
                  <span className="value">
                    {webEngine === "system" ? "系统 Tailscale" : "内置 Tailscale"} · {webTunnel.detail || webTunnel.state}
                  </span>
                </div>
                <div className="wb-diag-row">
                  <span className="label">Web 本机监听</span>
                  <span className="value"><code>http://127.0.0.1:{webPort}/mcp</code></span>
                </div>
                {webUrl && (
                  <div className="wb-diag-row">
                    <span className="label">公网 MCP</span>
                    <div className="wb-diag-actions">
                      <code className="wb-url-code">{webUrl}</code>
                      <button
                        type="button"
                        className="secondary wb-mini-btn"
                        onClick={() => onCopyEndpoint(webUrl!, "web")}
                      >
                        {copiedKey === "diag-web-url" ? "已复制" : "复制"}
                      </button>
                    </div>
                  </div>
                )}
              </>
            )}
            {(["local", "deepSeek"] as const).map((channel) => {
              const url = channel === "local" ? localUrl : deepseekUrl;
              if (!url) return null;
              return (
                <div className="wb-diag-row" key={channel}>
                  <span className="label">{bridgeChannelNames[channel]} 回环</span>
                  <div className="wb-diag-actions">
                    <code className="wb-url-code">{url}</code>
                    <button
                      type="button"
                      className="secondary wb-mini-btn"
                      onClick={() => onCopyEndpoint(url, channel)}
                    >
                      {copiedKey === `diag-${channel}-url` ? "已复制" : "复制扩展连接地址"}
                    </button>
                    <button
                      type="button"
                      className="secondary wb-mini-btn"
                      onClick={() => onCopyEndpoint(url, channel, true)}
                    >
                      复制 Bearer 口令
                    </button>
                  </div>
                </div>
              );
            })}
            {(gptRunning || gptTunnelId || gptUrl) && (
              <>
                <div className="wb-diag-row">
                  <span className="label">GPT Chat</span>
                  <span className="value">
                    {gptSnapshot?.status === "ready"
                      ? "已就绪"
                      : gptSnapshot?.status === "reconnecting"
                        ? "正在恢复连接"
                        : gptSnapshot?.status === "starting"
                        ? "启动中"
                        : gptSnapshot?.status === "fault"
                          ? "异常"
                          : "未启动"}
                    {gptSnapshot?.workspace_path ? ` · ${gptSnapshot.workspace_path}` : ""}
                  </span>
                </div>
                {gptTunnelId && (
                  <div className="wb-diag-row">
                    <span className="label">Tunnel ID</span>
                    <div className="wb-diag-actions">
                      <code className="wb-url-code">{gptTunnelId}</code>
                      {onCopyGptValue && (
                        <button
                          type="button"
                          className="secondary wb-mini-btn"
                          onClick={() => onCopyGptValue(gptTunnelId, "diag-gpt-tunnel")}
                        >
                          {copiedKey === "diag-gpt-tunnel" ? "已复制" : "复制 Tunnel ID"}
                        </button>
                      )}
                    </div>
                  </div>
                )}
                {gptUrl && (
                  <div className="wb-diag-row">
                    <span className="label">GPT Chat 回环</span>
                    <div className="wb-diag-actions">
                      <code className="wb-url-code">{gptUrl}</code>
                      {onCopyGptValue && (
                        <button
                          type="button"
                          className="secondary wb-mini-btn"
                          onClick={() => onCopyGptValue(gptUrl, "diag-gpt-url")}
                        >
                          {copiedKey === "diag-gpt-url" ? "已复制" : "复制地址"}
                        </button>
                      )}
                      {onCopyGptToken && (
                        <button
                          type="button"
                          className="secondary wb-mini-btn"
                          onClick={onCopyGptToken}
                        >
                          {copiedKey === "diag-gpt-token" ? "已复制口令" : "复制访问令牌"}
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        ) : !statusUnavailable && (
          <p className="wb-muted wb-small" style={{ margin: 0 }}>
            本地桥接服务已停止。
          </p>
        )}
        {matrix && channelIds.map((id) => {
          const channel = matrix.channels[id];
          if (!channel?.last_error) return null;
          const label = id === "gemini_web" ? "Web" : id === "google_studio" ? "Google Studio" : id === "deepseek_web" ? "DeepSeek Web" : "GPT Chat";
          return <p key={id} className="wb-field-error" role="alert">{label}：{channel.last_error}</p>;
        })}
      </section>

      <section className="wb-setting-group">
        <div className="wb-log-toolbar wb-diag-toolbar">
          <div className="wb-setting-title" style={{ margin: 0 }}>
            诊断日志（{visibleLogs.length}）
          </div>
          <div className="inline-actions">
            <select
              aria-label="日志通道"
              value={filter}
              onChange={(event) => setFilter(event.target.value as LogFilter)}
            >
              <option value="all">全部通道</option>
              <option value="web">{bridgeChannelNames.web}</option>
              <option value="local">{bridgeChannelNames.local}</option>
              <option value="deepSeek">{bridgeChannelNames.deepSeek}</option>
              <option value="gptChat">GPT Chat</option>
            </select>
            <button
              type="button"
              aria-pressed={toolsOnly}
              className={`wb-recent-chip ${toolsOnly ? "selected" : ""}`}
              onClick={() => setToolsOnly((v) => !v)}
            >
              仅看工具调用
            </button>
            <button
              type="button"
              className="secondary wb-mini-btn"
              disabled={busy || logs.length === 0}
              onClick={() => onClearLogs(filter)}
            >
              清空
            </button>
          </div>
        </div>
        <div className="wb-log-list wb-diag-log-list">
          {visibleLogs.length === 0 ? (
            <p className="wb-muted wb-small" style={{ margin: 0 }}>
              暂无日志
            </p>
          ) : (
            visibleLogs.map((entry, idx) => (
              <div className="wb-log-row" key={`${entry.tsMs}-${idx}`}>
                <span className="wb-log-ts">{formatLogTime(entry.tsMs)}</span>
                <span>[{diagChannelNames[entry.channel]}] {entry.message}</span>
              </div>
            ))
          )}
        </div>
      </section>
    </WebBridgeDialog>
  );
}
