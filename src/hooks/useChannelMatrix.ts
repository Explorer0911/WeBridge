import { createRefreshQueue, classifyRevision } from "./channelRefreshQueue";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import type { ApprovedClient, FileChangeRecord, LogEntry, LoopbackGuideStatus, PendingOAuth, PresetCommand, Preview, TailscaleEngine, TunnelMode, TunnelSnapshot, WebBridgePage, WebBridgeStatus } from "../components/webBridgeTypes";

export const channelIds = ["gemini_web", "google_studio", "deepseek_web", "gpt_chat"] as const;
export type ChannelId = (typeof channelIds)[number];
export const channelNames: Record<ChannelId, string> = {
  gemini_web: "Gemini Web", google_studio: "Google Studio", deepseek_web: "DeepSeek Web", gpt_chat: "GPT Chat",
};
export const pageChannel: Record<WebBridgePage, ChannelId> = { web: "gemini_web", aistudio: "google_studio", deepseek: "deepseek_web" };
export type ChannelPermission = "read_only" | "approval" | "auto_read" | "direct_read_write";
export type ChannelConfig = {
  enabled: boolean;
  bind_port: number | null;
  workspace_path: string | null;
  follow_global_workspace: boolean;
  permission_level: ChannelPermission;
  shell_enabled: boolean;
  shell_auto_approve: boolean;
  autostart: boolean;
  bridge_endpoint_note?: string | null;
  tunnel_id?: string | null;
  extension_origin?: string | null;
};
export type ChannelDefaults = {
  theme: "default" | "blue" | "plaster";
  workspace_path: string | null;
  recent_folders: string[];
  remember_folders: boolean;
};
type ChannelEntry = { channel_id: ChannelId; workspace_path: string | null };
export type ConnectionObservations = {
  authenticated_requests: number; last_authenticated_ms: number | null;
  last_session_ms: number | null; last_catalog_ms: number | null;
  last_tool_response_ms: number | null; last_tool_success_ms: number | null;
  tool_successes: number; tool_errors: number; consecutive_tool_errors: number;
  rejected_requests: number; consecutive_rejections: number;
  last_rejection_ms: number | null; last_rejection: string | null;
};
export type ConnectionDiagnostics = {
  listener: "listening" | "stopped" | "fault";
  transport: "ready" | "observed" | "waiting" | "starting" | "reconnecting" | "fault" | "unavailable";
  client: "session_observed" | "authenticated_only" | "not_observed" | "unavailable";
  session: "observed" | "restored_unverified" | "none" | "unavailable";
  tool: "responded" | "error" | "not_observed" | "unavailable";
  stored_sessions: number;
  observations: ConnectionObservations;
  control_plane?: { checked_ms: number | null; local_ready: boolean; metrics_available: boolean; last_poll_success_ms: number | null; poll_successes: number; poll_errors: number; current_http_error: number | null; recent_poll_healthy: boolean } | null;
};
export type ChannelSnapshot = ChannelEntry & {
  enabled: boolean;
  status: "stopped" | "starting" | "ready" | "reconnecting" | "fault";
  running: boolean;
  port: number | null;
  config: ChannelConfig;
  mcp_url: string | null;
  listening_addr: string | null;
  active_sessions: number;
  diagnostics?: ConnectionDiagnostics;
  last_error: string | null;
  connection_detail?: string | null;
  runtime_key_saved?: boolean;
  runtime_key_length?: number | null;
  pending: (Preview & ChannelEntry)[];
  recent_changes: (FileChangeRecord & ChannelEntry)[];
  logs: (LogEntry & ChannelEntry)[];
  preset_tasks: WebBridgeStatus["presetTasks"];
  loopback_guide?: LoopbackGuideStatus | null;
  web_connection: { tunnel: TunnelSnapshot; pending_oauth: PendingOAuth[]; approved_clients: ApprovedClient[] } | null;
};
export type SharedSettings = {
  onboarding_completed: boolean;
  tunnel_mode: TunnelMode;
  tailscale_engine: TailscaleEngine;
  tailscale_hostname: string;
  allow_list_files: boolean;
  wake_on_approval: boolean;
  presets: PresetCommand[];
};
export type ChannelMatrix = {
  revision?: number;
  focused_channel: ChannelId;
  global_defaults: ChannelDefaults;
  shared_settings: SharedSettings;
  channels: Partial<Record<ChannelId, ChannelSnapshot>>;
};

export function useChannelMatrix(initialPage?: WebBridgePage) {
  const [matrix, setMatrix] = useState<ChannelMatrix>();
  const [error, setError] = useState<string | null>(null);
  const [lastUpdatedMs, setLastUpdatedMs] = useState(() => Date.now());
  const hasSnapshot = useRef(false);
  const [focusedChannelId, setFocus] = useState<ChannelId>(initialPage ? pageChannel[initialPage] : "gemini_web");
  const hasFocus = useRef(initialPage !== undefined);
  const focusWrites = useRef(Promise.resolve());
  const mounted = useRef(false);
  const minimized = useRef(false);
  const lastEvent = useRef<number | undefined>(undefined);
  const coveredFullRevision = useRef(0);
  const queue = useRef<ReturnType<typeof createRefreshQueue<ChannelId>> | null>(null);
  if (!queue.current) {
    queue.current = createRefreshQueue<ChannelId>(async (scope) => {
      if (!mounted.current || document.hidden || minimized.current) return;
      const requested = hasSnapshot.current ? scope : undefined;
      try {
        const response = await invoke<ChannelMatrix>("get_channel_matrix", requested ? { channelIds: requested } : {});
        if (!mounted.current) return;
        hasSnapshot.current = true;
        if (!requested && typeof response.revision === "number") {
          coveredFullRevision.current = Math.max(coveredFullRevision.current, response.revision);
          lastEvent.current = Math.max(lastEvent.current ?? 0, response.revision);
        }
        if (!hasFocus.current) {
          hasFocus.current = true;
          setFocus(response.focused_channel);
        }
        setMatrix((previous) => requested && previous
          ? { ...response, channels: { ...previous.channels, ...response.channels } }
          : response);
        setError(null);
        setLastUpdatedMs(Date.now());
      } catch (reason) {
        if (mounted.current) setError(String(reason));
        throw reason;
      }
    });
  }
  const refreshMatrix = useCallback((channelId?: ChannelId) => queue.current!.request(channelId ? [channelId] : undefined), []);
  useEffect(() => {
    mounted.current = true;
    let live = true;
    let timeout: number | undefined;
    let full = false;
    let visibilitySerial = 0;
    let listenerReady = false;
    let paused = document.hidden || minimized.current;
    const nativeWindow = isTauri() ? getCurrentWindow() : undefined;
    const dirty = new Set<ChannelId>();
    const isPaused = () => document.hidden || minimized.current;
    const refresh = () => {
      if (live && !isPaused()) void refreshMatrix().catch(() => undefined);
    };
    const reconcileVisibility = () => {
      const next = isPaused();
      if (paused === next) return false;
      paused = next;
      window.clearTimeout(timeout);
      timeout = undefined;
      dirty.clear();
      full = false;
      if (!paused && listenerReady) refresh();
      return true;
    };
    const checkNativeVisibility = async () => {
      if (!nativeWindow) return reconcileVisibility();
      const serial = ++visibilitySerial;
      try {
        const value = await nativeWindow.isMinimized();
        if (!live || serial !== visibilitySerial) return false;
        minimized.current = value;
      } catch {
        if (!live || serial !== visibilitySerial) return false;
      }
      return reconcileVisibility();
    };
    const flush = async () => {
      timeout = undefined;
      // Native minimize events and WebView visibility events can be reordered.
      // Recheck at the batch boundary before making an actual matrix request.
      await checkNativeVisibility();
      if (!live || isPaused()) return;
      const scope = full ? undefined : [...dirty];
      full = false;
      dirty.clear();
      if (!scope || scope.length) void queue.current!.request(scope).catch(() => undefined);
    };
    const listener = listen<{ revision: number; channel_id: ChannelId | null }>("gemini-web-changed", ({ payload }) => {
      if (!live || isPaused()) return;
      const revision = payload?.revision;
      if (typeof revision === "number" && revision <= coveredFullRevision.current) return;
      const mode = classifyRevision(lastEvent.current, revision);
      if (mode === "ignore") return;
      if (typeof revision === "number" && Number.isSafeInteger(revision)) {
        lastEvent.current = Math.max(lastEvent.current ?? 0, revision);
      }
      if (mode === "full" || !payload?.channel_id || !channelIds.includes(payload.channel_id)) {
        full = true;
        dirty.clear();
      } else if (!full) dirty.add(payload.channel_id);
      timeout ??= window.setTimeout(() => void flush(), 120);
    });
    const initialize = async () => {
      await checkNativeVisibility();
      if (!live) return;
      listenerReady = true;
      refresh();
    };
    void listener.then(initialize, initialize);
    const onNativeVisibility = () => void checkNativeVisibility();
    const nativeListeners = nativeWindow
      ? [nativeWindow.onFocusChanged(onNativeVisibility), nativeWindow.onResized(onNativeVisibility)]
      : [];
    const onVisibilityChange = () => {
      reconcileVisibility();
      void checkNativeVisibility();
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    // Reconciliation remains a fallback for lost native window notifications.
    // While minimized it reads only the native window flag, not channel state.
    const timer = window.setInterval(async () => {
      const changed = await checkNativeVisibility();
      if (!changed) refresh();
    }, 20000);
    return () => {
      live = false;
      mounted.current = false;
      window.clearTimeout(timeout);
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      void listener.then((unlisten) => unlisten(), () => undefined);
      for (const subscription of nativeListeners) {
        void subscription.then((unlisten) => unlisten(), () => undefined);
      }
    };
  }, [refreshMatrix]);
  const focus = (channelId: ChannelId) => {
    hasFocus.current = true;
    setFocus(channelId);
    const write = focusWrites.current.then(() => invoke<void>("focus_channel", { channelId }));
    focusWrites.current = write.catch(() => undefined);
    return write;
  };
  return { matrix, error, lastUpdatedMs, focusedChannelId, focus, refreshMatrix };
}
