import { describe, expect, it } from "vitest";
import { useChannelProjection } from "../hooks/useChannelProjection";
import type { ChannelId, ChannelMatrix, ChannelSnapshot } from "../hooks/useChannelMatrix";

function channel(id: ChannelId, overrides: Partial<ChannelSnapshot> = {}): ChannelSnapshot {
  return {
    channel_id: id, enabled: false, running: false, status: "stopped",
    workspace_path: id, port: null, mcp_url: null, listening_addr: null, active_sessions: 0, last_error: null,
    config: { enabled: false, bind_port: 0, workspace_path: id, follow_global_workspace: false,
      permission_level: "auto_read", shell_enabled: true, shell_auto_approve: false, autostart: false },
    pending: [], recent_changes: [], logs: [], preset_tasks: [], web_connection: null,
    ...overrides,
  };
}
function matrix(): ChannelMatrix {
  return {
    focused_channel: "gemini_web",
    global_defaults: { theme: "default", workspace_path: null, recent_folders: [], remember_folders: true },
    shared_settings: { onboarding_completed: true, tunnel_mode: "tailscale", tailscale_engine: "embedded",
      tailscale_hostname: "webridge", allow_list_files: true, wake_on_approval: true, presets: [] },
    channels: { gemini_web: channel("gemini_web"), google_studio: channel("google_studio"),
      deepseek_web: channel("deepseek_web"), gpt_chat: channel("gpt_chat") },
  };
}

function project(m: ChannelMatrix, page: "web" | "aistudio" | "deepseek") {
  return useChannelProjection({ page, matrix: m, status: null, tailscaleHostname: "webridge", localPort: "", deepseekPort: "38451" });
}

describe("direct four-channel page projection", () => {
  it("preserves independent config, auto-port and effective global workspace", () => {
    const m = matrix();
    const local = m.channels.google_studio!;
    local.config.permission_level = "approval";
    local.config.follow_global_workspace = true;
    local.config.workspace_path = null;
    local.workspace_path = "global";
    m.channels.gpt_chat!.config.permission_level = "read_only";
    const studio = project(m, "aistudio");
    expect(studio.selectedFolder).toBe("global");
    expect(studio.fixedPort).toBe(0);
    expect(studio.currentPerm).toBe("approval");
    expect(project(m, "web").currentPerm).toBe("autoRead");
    expect(project(m, "deepseek").selectedFolder).toBe("deepseek_web");
    local.workspace_path = null;
    expect(project(m, "aistudio").selectedFolder).toBe("");
  });
  it("keeps stopped channels idle when only GPT is active", () => {
    const m = matrix();
    m.channels.gpt_chat = channel("gpt_chat", { enabled: true, running: true, status: "ready", port: 38452 });
    for (const page of ["web", "aistudio", "deepseek"] as const) {
      const view = project(m, page);
      expect(view.webRunning).toBe(false);
      expect(view.loopbackRunning).toBe(false);
      expect(view.pendingTotal).toBe(0);
    }
  });
  it("retains Web tunnel detail and keeps loopback activities isolated", () => {
    const m = matrix();
    m.channels.gemini_web = channel("gemini_web", {
      running: true, enabled: true, status: "starting", port: 38449,
      web_connection: { tunnel: { mode: "tailscale", state: "needs_login", publicBaseUrl: null, detail: "login", severity: null }, pending_oauth: [], approved_clients: [] },
    });
    m.channels.google_studio = channel("google_studio", { running: true, status: "ready", port: 38450, mcp_url: "http://127.0.0.1:38450/mcp" });
    m.channels.google_studio!.loopback_guide = { rejectedOrigin: "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", receivedRequest: true };
    m.channels.deepseek_web!.loopback_guide = { receivedRequest: false };
    m.channels.deepseek_web!.logs = [{ tsMs: 2, message: "MCP 工具调用: read_files", channel_id: "deepseek_web", workspace_path: "deepseek_web" }];
    const web = project(m, "web");
    const studio = project(m, "aistudio");
    const deepseek = project(m, "deepseek");
    expect(web.webRunning).toBe(true);
    expect(web.webTunnel?.state).toBe("needs_login");
    expect(web.webUrl).toBeNull();
    expect(studio.loopbackUrl).toBe("http://127.0.0.1:38450/mcp");
    expect(studio.loopbackGuide?.receivedRequest).toBe(true);
    expect(studio.loopbackGuide?.rejectedOrigin).toBe("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    expect(deepseek.loopbackGuide?.receivedRequest).toBe(false);
    expect(deepseek.activity.length).toBe(1);
    expect(web.activity).toEqual([]);
    expect(studio.activity).toEqual([]);
  });
});
