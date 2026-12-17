import { useCallback, useEffect, useRef, useState } from "react";
import type { ChannelMatrix } from "./useChannelMatrix";
import type {
  TailscaleEngine,
  WebBridgeModal,
  WebBridgeStatus,
} from "../components/webBridgeTypes";

export function useBridgeStatus(params: {
  initialStatus: WebBridgeStatus | null;
  initialModal: WebBridgeModal;
  hasInitialPage: boolean;
  matrix?: ChannelMatrix;
  matrixError: string | null;
  lastUpdatedMs: number;
  refreshMatrix: () => Promise<void>;
}) {
  const { initialStatus, initialModal, hasInitialPage, matrix, matrixError, lastUpdatedMs, refreshMatrix } = params;

  const [wizardStep, setWizardStep] = useState<number | null>(() => null);
  const shared = matrix?.shared_settings;
  const local = matrix?.channels.google_studio?.config;
  const deepseek = matrix?.channels.deepseek_web?.config;
  const [tailscaleEngine, setTailscaleEngine] = useState<TailscaleEngine>(
    initialStatus?.tailscaleEngine ?? "embedded",
  );
  const [tailscaleHostname, setTailscaleHostname] = useState("webridge");
  const [tailscaleAuthKey, setTailscaleAuthKey] = useState("");
  const [localPort, setLocalPort] = useState("38450");
  const [deepseekPort, setDeepseekPort] = useState("38451");
  const [extensionOrigin, setExtensionOrigin] = useState("");
  const [deepseekExtensionOrigin, setDeepseekExtensionOrigin] = useState("");
  const allowListFiles = shared?.allow_list_files ?? initialStatus?.allowListFiles ?? true;
  const wakeOnApproval = shared?.wake_on_approval ?? true;
  const statusUnavailable = matrixError !== null;
  const nowMs = lastUpdatedMs;
  const userSwitchedPage = useRef(hasInitialPage);
  const checkedOnboarding = useRef(false);
  useEffect(() => {
    if (!matrix || checkedOnboarding.current) return;
    checkedOnboarding.current = true;
    const folders = [...Object.values(matrix.channels).map((channel) => channel?.workspace_path), ...matrix.global_defaults.recent_folders];
    if (!initialStatus && !initialModal && !userSwitchedPage.current && !matrix.shared_settings.onboarding_completed && !folders.some((folder) => folder?.trim())) {
      setWizardStep(1);
    }
  }, [matrix, initialStatus, initialModal]);
  // Only connection fields have drafts.
  useEffect(() => { if (shared) setTailscaleEngine(shared.tailscale_engine); }, [shared?.tailscale_engine]);
  useEffect(() => { if (shared) setTailscaleHostname(shared.tailscale_hostname); }, [shared?.tailscale_hostname]);
  useEffect(() => { if (local) setLocalPort(local.bind_port ? String(local.bind_port) : ""); }, [local?.bind_port]);
  useEffect(() => { if (deepseek) setDeepseekPort(deepseek.bind_port ? String(deepseek.bind_port) : ""); }, [deepseek?.bind_port]);
  useEffect(() => { if (local) setExtensionOrigin(local.extension_origin ?? ""); }, [local?.extension_origin]);
  useEffect(() => { if (deepseek) setDeepseekExtensionOrigin(deepseek.extension_origin ?? ""); }, [deepseek?.extension_origin]);

  const refresh = useCallback(() => refreshMatrix(), [refreshMatrix]);

  const markPageSwitched = useCallback(() => {
    userSwitchedPage.current = true;
  }, []);

  return {
    wizardStep,
    setWizardStep,
    tailscaleEngine,
    setTailscaleEngine,
    tailscaleHostname,
    setTailscaleHostname,
    tailscaleAuthKey,
    setTailscaleAuthKey,
    localPort,
    setLocalPort,
    deepseekPort,
    setDeepseekPort,
    extensionOrigin,
    setExtensionOrigin,
    deepseekExtensionOrigin,
    setDeepseekExtensionOrigin,
    allowListFiles,
    wakeOnApproval,
    statusUnavailable,
    nowMs,
    refresh,
    markPageSwitched,
  };
}
