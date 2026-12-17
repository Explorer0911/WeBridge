import { describe, expect, it } from "vitest";
import type { ChannelSnapshot, ConnectionDiagnostics } from "../hooks/useChannelMatrix";
import { connectionEvidenceLabel, diagnosticRows } from "../components/connectionDiagnostics";

const baseline: ConnectionDiagnostics = {
  listener: "listening", transport: "ready", client: "not_observed",
  session: "restored_unverified", tool: "not_observed", stored_sessions: 3,
  observations: {
    authenticated_requests: 0, last_authenticated_ms: null, last_session_ms: null,
    last_catalog_ms: null, last_tool_response_ms: null, last_tool_success_ms: null,
    tool_successes: 0, tool_errors: 0, consecutive_tool_errors: 0,
    rejected_requests: 0, consecutive_rejections: 0, last_rejection_ms: null, last_rejection: null,
  }
};
const channel = (diagnostics: ConnectionDiagnostics, status: ChannelSnapshot["status"] = "ready") =>
  ({ channel_id: "gpt_chat", status, diagnostics } as ChannelSnapshot);

describe("passive connection diagnostics", () => {
  it("distinguishes transport readiness and restored sessions from MCP evidence", () => {
    expect(connectionEvidenceLabel(channel(baseline), "fallback")).toBe("隧道就绪 · 待 MCP 接入");
    const rows = Object.fromEntries(diagnosticRows(baseline));
    expect(rows["MCP 会话"]).toContain("尚未验证");
    expect(rows["客户端"]).toContain("未观察到");
    expect(connectionEvidenceLabel(channel({...baseline,client:"authenticated_only"}), "fallback")).toContain("待验证");
    expect(connectionEvidenceLabel(channel({...baseline,client:"session_observed"}), "fallback")).toContain("已观察到");
    expect(connectionEvidenceLabel(channel(baseline,"reconnecting"), "正在重连")).toBe("正在重连");
  });
  it("separates control-plane failures and tool responses from execution success", () => {
    const d:ConnectionDiagnostics={...baseline,tool:"error",observations:{...baseline.observations,
      last_rejection:"session_not_found",rejected_requests:2,consecutive_rejections:1,
      tool_errors:3,consecutive_tool_errors:2},
      control_plane:{checked_ms:0,local_ready:true,metrics_available:true,last_poll_success_ms:null,poll_successes:0,poll_errors:4,current_http_error:429,recent_poll_healthy:false}};
    const rows=Object.fromEntries(diagnosticRows(d));
    expect(rows["工具响应"]).toContain("不等于命令已完成");
    expect(rows["最近拒绝"]).toContain("404");
    expect(rows["控制面错误"]).toBe("HTTP 429");
    expect(rows["控制面轮询"]).toBe("尚未确认成功");
  });
});
