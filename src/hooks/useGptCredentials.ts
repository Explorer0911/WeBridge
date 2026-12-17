import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState, type ClipboardEvent, type FormEvent } from "react";
import type { ChannelSnapshot } from "./useChannelMatrix";

export function useGptCredentials(snapshot: ChannelSnapshot | undefined, run: (operation: () => Promise<unknown>) => Promise<void>, setMessage: (text: string, isError?: boolean) => void) {
  const savedTunnelId = snapshot?.config.tunnel_id ?? "";
  const runtimeKeySaved = Boolean(snapshot?.runtime_key_saved);
  const runtimeKeyLength = snapshot?.runtime_key_length ?? 0;
  const [tunnelId, setTunnelId] = useState(savedTunnelId);
  const [runtimeKey, setRuntimeKey] = useState("");
  const [runtimeKeyEditing, setRuntimeKeyEditing] = useState(!runtimeKeySaved);
  const [runtimeKeyFocused, setRuntimeKeyFocused] = useState(false);

  useEffect(() => {
    setTunnelId(savedTunnelId);
  }, [savedTunnelId]);

  useEffect(() => {
    if (runtimeKeySaved) {
      setRuntimeKeyEditing(false);
      setRuntimeKey("");
    }
  }, [runtimeKeySaved]);

  const savedRuntimeKeyMask =
    runtimeKeySaved && runtimeKeyLength > 0 ? "*".repeat(Math.min(runtimeKeyLength, 32)) : "";
  const runtimeKeyDisplayValue = runtimeKeyEditing
    ? runtimeKey
    : runtimeKeyFocused
      ? savedRuntimeKeyMask
      : "";

  const startRuntimeKeyReplacement = (value = "") => {
    setRuntimeKeyEditing(true);
    setRuntimeKey(value);
  };

  const handleRuntimeKeyBeforeInput = (event: FormEvent<HTMLInputElement>) => {
    if (runtimeKeyEditing || !runtimeKeySaved) return;
    const input = event.nativeEvent as InputEvent;
    if ((input.inputType ?? "").startsWith("delete")) {
      event.preventDefault();
      startRuntimeKeyReplacement();
    } else if ((input.inputType ?? "").startsWith("insert") && input.data) {
      event.preventDefault();
      startRuntimeKeyReplacement(input.data);
    }
  };

  const handleRuntimeKeyPaste = (event: ClipboardEvent<HTMLInputElement>) => {
    if (runtimeKeyEditing || !runtimeKeySaved) return;
    event.preventDefault();
    startRuntimeKeyReplacement(event.clipboardData.getData("text"));
  };

  const canSaveCredentials =
    Boolean(tunnelId.trim()) && (runtimeKeyEditing ? Boolean(runtimeKey.trim()) : runtimeKeySaved);
  const credentialsDirty =
    tunnelId.trim() !== savedTunnelId ||
    (runtimeKeyEditing && Boolean(runtimeKey.trim())) ||
    !runtimeKeySaved;
  const handleSaveCredentials = () => {
    const trimmedTunnel = tunnelId.trim();
    if (!trimmedTunnel) {
      setMessage("请输入 Tunnel ID", true);
      return;
    }
    const nextKey = runtimeKeyEditing ? runtimeKey.trim() : "";
    if (!runtimeKeySaved && !nextKey) {
      setMessage("请输入 Runtime API Key", true);
      return;
    }
    void run(async () => {
      await invoke("save_gpt_tunnel_credentials", {
        tunnelId: trimmedTunnel,
        runtimeKey: nextKey || null,
      });
      setRuntimeKey("");
      setRuntimeKeyEditing(false);
      setRuntimeKeyFocused(false);
      setMessage("已保存 OpenAI Tunnel 凭据。");
    });
  };


  return { savedTunnelId, runtimeKeySaved, tunnelId, setTunnelId, runtimeKeyEditing, setRuntimeKey, setRuntimeKeyFocused, runtimeKeyDisplayValue, handleRuntimeKeyBeforeInput, handleRuntimeKeyPaste, canSaveCredentials, credentialsDirty, handleSaveCredentials };
}
