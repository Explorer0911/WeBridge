import type { ChannelSnapshot, ConnectionDiagnostics } from "../hooks/useChannelMatrix";

export function connectionEvidenceLabel(snapshot: ChannelSnapshot | undefined, fallback: string): string {
  const d = snapshot?.diagnostics;
  if (!d || snapshot?.status !== "ready") return fallback;
  const local = snapshot.channel_id === "google_studio" || snapshot.channel_id === "deepseek_web";
  const ready = local ? "本机监听就绪" : "隧道就绪";
  if (d.client === "session_observed") return ready + " · 已观察到 MCP 接入";
  if (d.client === "authenticated_only") return ready + " · 待验证 MCP 会话";
  return ready + " · 待 MCP 接入";
}

const labels = {
  listener: { listening: "监听正常", stopped: "未启动", fault: "监听异常" },
  transport: { ready: "隧道就绪（非平台在线）", observed: "已观察到认证请求", waiting: "待扩展认证请求", starting: "正在启动", reconnecting: "正在重连", fault: "传输异常", unavailable: "不可用" },
  client: { session_observed: "已观察到有效 MCP 请求", authenticated_only: "仅收到认证请求", not_observed: "本次运行未观察到", unavailable: "不可用" },
  session: { observed: "已观察到会话通信", restored_unverified: "已恢复记录，尚未验证", none: "无会话记录", unavailable: "不可用" },
  tool: { responded: "最近工具响应未报 MCP 错误", error: "最近工具响应报错", not_observed: "尚无工具响应", unavailable: "不可用" },
};
const reasons: Record<string, string> = {
  authentication_rejected: "认证拒绝（401）", origin_or_access_rejected: "来源或访问拒绝（403）",
  rate_limited: "限流（429）", host_rejected: "Host 不匹配（421）",
  session_not_found: "会话不存在或身份不匹配（404）", invalid_mcp_request: "MCP 请求格式不符合要求",
};
const time = (ms: number | null) => ms == null ? "—" : new Date(ms).toLocaleString();
export function diagnosticRows(d: ConnectionDiagnostics): [string, string][] {
  const o = d.observations;
  return [
    ["本地监听", labels.listener[d.listener]],
    ["传输层", labels.transport[d.transport]],
    ["客户端", labels.client[d.client]],
    ["MCP 会话", labels.session[d.session] + " · 保存记录 " + d.stored_sessions + " 条"],
    ["工具响应", labels.tool[d.tool] + "（不等于命令已完成）"],
    ["最近认证", time(o.last_authenticated_ms) + " · " + o.authenticated_requests + " 次"],
    ["最近会话", time(o.last_session_ms)],
    ["工具发现", time(o.last_catalog_ms)],
    ["最近响应", time(o.last_tool_response_ms)],
    ["最近无错响应", time(o.last_tool_success_ms)],
    ["响应统计", "无错 " + o.tool_successes + " / 报错 " + o.tool_errors + " / 连续报错 " + o.consecutive_tool_errors],
    ["拒绝统计", o.rejected_requests + " 次 · 连续 " + o.consecutive_rejections],
    ["最近拒绝", o.last_rejection == null ? "—" : (reasons[o.last_rejection] ?? "请求被拒绝") + " · " + time(o.last_rejection_ms)],
    ...(d.control_plane ? [
      ["控制面检查", time(d.control_plane.checked_ms) + " · " + (d.control_plane.local_ready ? "本机客户端就绪" : "本机客户端未就绪")],
      ["控制面轮询", d.control_plane.recent_poll_healthy ? "近期成功" : "尚未确认成功"],
      ["轮询成功时间", time(d.control_plane.last_poll_success_ms)],
      ["轮询统计", "成功 " + d.control_plane.poll_successes + " / 失败 " + d.control_plane.poll_errors + (d.control_plane.metrics_available ? "" : "（历史或尚无数据）")],
      ["控制面错误", d.control_plane.current_http_error == null ? "—" : "HTTP " + d.control_plane.current_http_error],
    ] as [string,string][] : []),
  ];
}
