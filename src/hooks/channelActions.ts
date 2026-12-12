import { invoke } from "@tauri-apps/api/core";
import type { ChannelId, ChannelConfig, ChannelPermission } from "./useChannelMatrix";
import type { BridgeChannel, PermissionLevel, TailscaleEngine } from "../components/webBridgeTypes";

export const legacyChannelId: Record<BridgeChannel, ChannelId> = {
  web: "gemini_web", local: "google_studio", deepSeek: "deepseek_web",
};
export const permissionToChannel: Record<PermissionLevel, ChannelPermission> = {
  readOnly: "read_only", approval: "approval", autoRead: "auto_read", directReadWrite: "direct_read_write",
};
export type ChannelStartOptions = {
  bind_port?: number;
  extension_origin?: string;
  tailscale_engine?: TailscaleEngine;
  tailscale_hostname?: string;
  tailscale_auth_key?: string;
};
export function setChannelEnabled(channelId: ChannelId, enabled: boolean, options?: ChannelStartOptions) {
  return invoke<void>("set_channel_enabled", { channelId, enabled, options });
}
export function updateChannelConfig(channelId: ChannelId, patch: Partial<ChannelConfig>) {
  return invoke<void>("update_channel_config", { channelId, patch });
}

export function updateSharedSettings(patch: { allow_list_files?: boolean; wake_on_approval?: boolean; remember_folders?: boolean }) {
  return invoke<void>("update_shared_settings", { patch });
}

export const permissionFromChannel: Record<ChannelPermission, PermissionLevel> = {
  read_only: "readOnly", approval: "approval", auto_read: "autoRead", direct_read_write: "directReadWrite",
};
