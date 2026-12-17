import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useBridgeActions } from "../hooks/useBridgeActions";
import { legacyChannelId, updateChannelConfig, updateSharedSettings } from "../hooks/channelActions";
import { useBridgeStatus } from "../hooks/useBridgeStatus";
import { useChannelProjection } from "../hooks/useChannelProjection";
import { connectionEvidenceLabel } from "./connectionDiagnostics";
import { ChannelStatusBar } from "./ChannelStatusBar";
import { ChannelWorkspaceBar } from "./ChannelWorkspaceBar";
import { ChannelPageIcon } from "./BrandIcons";
import { needsSetupWizard, SetupWizard, type GuideLink } from "./SetupWizard";
import {
  ActivityFeedSection,
  ApprovalsAndTasksSection,
  OAuthApprovalsSection,
} from "./WeBridgeActivityAndApprovals";
import { GptChannelPanel } from "./ChannelMatrixPanels";
import { GptTunnelWizardDialog } from "./GptTunnelWizardDialog";
import { pageChannel, useChannelMatrix, type ChannelConfig, type ChannelId } from "../hooks/useChannelMatrix";
import { WeBridgeModals } from "./WeBridgeModals";
import {
  type PermissionLevel,
  type PresetCommand,
  type SavedConfig,
  type SurfaceTheme,
  type WebBridgeModal,
  type WebBridgePage,
  type WebBridgeStatus,
  applySurfaceTheme,
  bridgeChannelNames,
  isToolCallLog,
  parseActivityLog,
  readSavedSurfaceTheme,
} from "./webBridgeTypes";

export {
  isToolCallLog,
  parseActivityLog,
  type PermissionLevel,
  type PresetCommand as WebBridgePresetCommand,
  type WebBridgeModal,
  type WebBridgePage,
  type WebBridgeStatus,
};

export function GeminiWeb({
  initialStatus = null,
  initialPage,
  initialModal = null,
  initialToast = null,
  initialConfig,
}: {
  initialStatus?: WebBridgeStatus | null;
  initialConfig?: SavedConfig;
  initialPage?: WebBridgePage;
  initialModal?: WebBridgeModal;
  initialToast?: { text: string; isError?: boolean } | null;
}) {
  const [lastNonGptPage, setPage] = useState<WebBridgePage>(initialPage ?? "web");
  const { matrix, error: matrixError, lastUpdatedMs, focusedChannelId, focus, refreshMatrix } = useChannelMatrix(initialPage);
  const [gptGuideOpen, setGptGuideOpen] = useState(false);
  const [gptEnabled, setGptEnabled] = useState(false);
  const gptFocused = focusedChannelId === "gpt_chat";
  const page: WebBridgePage = focusedChannelId === "google_studio" ? "aistudio" : focusedChannelId === "deepseek_web" ? "deepseek" : gptFocused ? lastNonGptPage : "web";
  const [activeModal, setActiveModal] = useState<WebBridgeModal>(initialModal);
  const {
    wizardStep: loadedWizardStep,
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
  } = useBridgeStatus({
    initialStatus,
    initialModal,
    hasInitialPage: initialPage !== undefined,
    matrix, matrixError, lastUpdatedMs, refreshMatrix,
  });

  const updateAutoStart = (enabled: boolean) =>
    void run(async () => {
      await updateChannelConfig(legacyChannelId[channel], { autostart: enabled });
      setMessage("已更新通道设置");
    });

  const updateShellEnabled = (enabled: boolean) =>
    void run(async () => {
      await updateChannelConfig(legacyChannelId[channel], { shell_enabled: enabled });
      setMessage("已更新通道设置");
    });

  const updateShellAutoApprove = (enabled: boolean) =>
    void run(async () => {
      await updateChannelConfig(legacyChannelId[channel], { shell_auto_approve: enabled });
      setMessage("已更新通道设置");
    });
  const initialWizardStep =
    initialConfig && !initialStatus && !initialModal && initialPage === undefined && needsSetupWizard(initialConfig)
      ? 1
      : null;
  const wizardStep = loadedWizardStep ?? initialWizardStep;

  const [toast, setToast] = useState<{ text: string; isError: boolean } | null>(
    initialToast
      ? { text: initialToast.text, isError: Boolean(initialToast.isError) }
      : null,
  );
  const [surfaceTheme, setSurfaceTheme] = useState<SurfaceTheme>(() => readSavedSurfaceTheme());

  useEffect(() => {
    applySurfaceTheme(surfaceTheme);
  }, [surfaceTheme]);
  const [titlebarActionsEl, setTitlebarActionsEl] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => {
    setTitlebarActionsEl(document.getElementById("wb-titlebar-actions"));
  }, []);
  const setMessage = (text: string, isError = false) =>
    setToast(text ? { text, isError } : null);

  const [expandedApproval, setExpandedApproval] = useState<string | null>(null);
  const [expandedChange, setExpandedChange] = useState<string | null>(null);
  const [fullTextMode, setFullTextMode] = useState<Record<string, boolean>>({});

  const mainRef = useRef<HTMLElement>(null);
  const prevPendingCountRef = useRef(0);

  const {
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
  } = useChannelProjection({
    page, matrix, status: matrix ? null : initialStatus,
    tailscaleHostname,
    localPort,
    deepseekPort,
  });

  useEffect(() => {
    if (pendingTotal > prevPendingCountRef.current) {
      const container = mainRef.current?.closest(".window-content");
      if (container) {
        container.scrollTo({ top: 0, behavior: "smooth" });
      }
    }
    prevPendingCountRef.current = pendingTotal;
  }, [pendingTotal]);

  useEffect(() => {
    if (!toast || toast.isError) return;
    const id = window.setTimeout(() => setToast(null), 3000);
    return () => window.clearTimeout(id);
  }, [toast]);

  function changePage(next: WebBridgePage) {
    markPageSwitched();
    setExpandedApproval(null);
    setExpandedChange(null);
    setFullTextMode({});
    setPage(next);
    void focus(pageChannel[next]).catch((error) => setMessage(String(error), true));
  }

  const {
    busy,
    copiedKey,
    staticCreds,
    setStaticCreds,
    run,
    startBridge,
    openWizard,
    changeWizardStep,
    finishWizard,
    startWizardConnection,
    trustWizardExtension,
    changePermission,
    createStaticClient,
    stopBridge,
    resetEmbeddedTailscale,
    requestTailscaleReauthorization,
    selectFolder,
    chooseOtherFolder,
    saveFolder,
    removeFolder,
    saveExtensionOrigin,
    savePresets,
    copyText,
    copyConnection,
  } = useBridgeActions({
    channel,
    isDeepSeek,
    wizardStep,
    setWizardStep,
    setActiveModal,
    setMessage,
    refresh,
    markPageSwitched,
    currentWebFolder,
    currentLocalFolder,
    currentDeepseekFolder,
    tailscaleEngine,
    invalidHostname,
    invalidLocalPort,
    invalidDeepseekPort,
    webRunning,
    webTunnel,
    loopbackRunning,
    loopbackUrl,
    fixedPort,
    fixedDeepseekPort,
    loopbackGuide,
    nodeHostname,
    tailscaleAuthKey,
    setTailscaleAuthKey,
    extensionOrigin,
    deepseekExtensionOrigin,
    setExtensionOrigin,
    setDeepseekExtensionOrigin,
  });

  const handleChangePermission = async (mode: PermissionLevel) => {
    await changePermission(mode);
  };
  const canReauthorizeFromBanner =
    tailscaleEngine === "embedded" && (matrix?.shared_settings.tailscale_engine ?? initialStatus?.tailscaleEngine ?? tailscaleEngine) === "embedded";
  const reauthorizeButton = canReauthorizeFromBanner && (
    <button type="button" className="secondary wb-btn-sm" disabled={busy} onClick={requestTailscaleReauthorization}>
      重新授权
    </button>
  );


  const oauthApprovals = (
    <OAuthApprovalsSection
      visible={channel === "web"}
      pendingOAuth={pendingOAuth}
      nowMs={nowMs}
      busy={busy}
      run={run}
      setMessage={setMessage}
    />
  );

  const approvalsAndTasks = (
    <ApprovalsAndTasksSection
      channel={channel}
      presetTasks={presetTasks}
      pendingOAuth={pendingOAuth}
      pendingFiles={pendingFiles}
      expandedApproval={expandedApproval}
      setExpandedApproval={setExpandedApproval}
      fullTextMode={fullTextMode}
      setFullTextMode={setFullTextMode}
      nowMs={nowMs}
      busy={busy}
      run={run}
      setMessage={setMessage}
    />
  );

  const activityFeed = (
    <ActivityFeedSection
      channel={channel}
      activity={activity}
      expandedChange={expandedChange}
      setExpandedChange={setExpandedChange}
      busy={busy}
      run={run}
      setMessage={setMessage}
    />
  );

  useEffect(() => {
    const selected = (Object.keys(pageChannel) as WebBridgePage[]).find((entry) => pageChannel[entry] === focusedChannelId);
    if (selected) setPage(selected);
  }, [focusedChannelId]);

  const matrixTheme = matrix?.global_defaults.theme;
  const initializedMatrixTheme = useRef(false);
  useEffect(() => {
    if (!matrixTheme) return;
    if (!initializedMatrixTheme.current && matrixTheme === "default" && readSavedSurfaceTheme() !== "default") {
      initializedMatrixTheme.current = true;
      return;
    }
    initializedMatrixTheme.current = true;
    const theme = matrixTheme === "blue" ? "crystal" : matrixTheme === "plaster" ? "alabaster" : "default";
    setSurfaceTheme(theme);
    applySurfaceTheme(theme);
  }, [matrixTheme]);

  useEffect(() => {
    const channelStatus = matrix?.channels.gpt_chat?.status;
    if (channelStatus) setGptEnabled(channelStatus === "ready");
  }, [matrix?.channels.gpt_chat?.status]);

  const gpt = matrix?.channels.gpt_chat;
  const updateChannel = (channelId: ChannelId, patch: Partial<ChannelConfig>) => run(async () => {
    await updateChannelConfig(channelId, patch);
    // run() refreshes the single channel matrix after the operation.
  });
  const gptConnected = gpt ? gpt.status === "ready" : gptEnabled;
  const gptConnecting = gpt?.status === "starting";
  if (wizardStep !== null && !gptFocused) {
    return (
      <SetupWizard
        key={channel}
        step={wizardStep}
        channel={channel}
        folder={selectedFolder}
        permission={currentPerm}
        shellEnabled={currentShellEnabled}
        shellAutoApprove={currentShellAutoApprove}
        port={loopbackPort}
        invalidPort={channel !== "web" && invalidLoopbackPort}
        tunnel={webTunnel ?? null}
        url={(channel === "web" ? webUrl : loopbackUrl) ?? null}
        running={channel === "web" ? webRunning : loopbackRunning}
        oauthReady={approvedClients.length > 0}
        oauthApprovals={oauthApprovals}
        loopbackGuide={loopbackGuide}
        staticCreds={staticCreds}
        busy={busy}
        notice={toast}
        onStep={changeWizardStep}
        onChooseChannel={(choice) => changePage(choice === "web" ? "web" : choice === "local" ? "aistudio" : "deepseek")}
        onChooseGpt={() => void run(async () => {
          await finishWizard();
          await focus("gpt_chat");
          setGptGuideOpen(true);
        })}
        onChooseFolder={() => void run(chooseOtherFolder)}
        onPermission={(mode) => void run(() => handleChangePermission(mode))}
        onToggleShellEnabled={updateShellEnabled}
        onToggleShellAutoApprove={updateShellAutoApprove}
        onPort={isDeepSeek ? setDeepseekPort : setLocalPort}
        onChangeExtensionOrigin={(value) => {
          if (channel === "local") setExtensionOrigin(value);
          else if (channel === "deepSeek") setDeepseekExtensionOrigin(value);
        }}
        onApplyExtensionOrigin={
          channel === "local" || channel === "deepSeek"
            ? (nextOrigin) => void run(() => saveExtensionOrigin(channel, nextOrigin))
            : undefined
        }
        onStart={() => void run(() => startWizardConnection())}
        onRetry={() => void run(() => startWizardConnection(true))}
        onFinish={() => void run(finishWizard)}
        onGuideLink={(target: GuideLink) => void run(() => invoke("gemini_web_open_guide_link", { target }))}
        onLogin={(url) => void run(() => invoke("gemini_web_open_url", { url }))}
        onCopy={(text) => void run(async () => {
          await navigator.clipboard.writeText(text);
          setMessage("已复制");
        })}
        onCopyConnection={(tokenOnly) => void run(async () => {
          const connection = await invoke<{ authenticatedUrl: string; token: string }>(
            "gemini_web_loopback_connection", { channel },
          );
          await navigator.clipboard.writeText(tokenOnly ? connection.token : connection.authenticatedUrl);
          setMessage("已复制");
        })}
        onTrustExtension={(origin) => void run(() => trustWizardExtension(origin))}
        onCreateStaticClient={(redirectUri) => void run(() => createStaticClient("WeBridge", redirectUri))}
        onReauthorizeConnector={() =>
          void run(async () => {
            await invoke("gemini_web_open_guide_link", { target: "geminiConnectors" });
            await refresh();
            setMessage(
              "已打开 Gemini 关联应用设置；请在现有连接上触发重新连接并在桌面端核对授权码批准，无需删除重建。",
            );
          })
        }
      />
    );
  }

        const topActionsNode = (
          <div className="top-actions wb-titlebar-actions">
            <button type="button" className="ghost wb-nav-action" onClick={gptFocused ? () => setGptGuideOpen(true) : openWizard}>接入向导</button>
            <button
              type="button"
              className="ghost wb-nav-action"
              onClick={() => setActiveModal("settings")}
            >
              设置
            </button>
            <button
              type="button"
              className="ghost wb-nav-action"
              onClick={() => setActiveModal("diagnostics")}
            >
              诊断
            </button>
          </div>
        );
  return (
    <>
      {titlebarActionsEl ? createPortal(topActionsNode, titlebarActionsEl) : topActionsNode}
      <main className="wb-shell" ref={mainRef}>
      <header className="wb-nav-bar">
        <nav className="wb-page-switch" aria-label="功能页面切换">
          <button
            type="button"
            className={`wb-page-btn ${!gptFocused && page === "web" ? "active" : ""} ${webRunning ? "is-open" : ""}`}
            aria-current={!gptFocused && page === "web" ? "page" : undefined}
            aria-description={connectionEvidenceLabel(matrix?.channels.gemini_web, webStatusTitle)}
            onClick={() => changePage("web")}
          >
            <ChannelPageIcon page="web" connected={webConnected} connecting={webConnecting} />
            <span>{bridgeChannelNames.web}</span>
            {(gptFocused || page !== "web") && webPendingCount > 0 && (
              <span className="wb-page-badge" aria-label={`${webPendingCount} 项待审批`}>{webPendingCount}</span>
            )}
          </button>
          <button
            type="button"
            className={`wb-page-btn ${!gptFocused && page === "aistudio" ? "active" : ""} ${localRunning ? "is-open" : ""}`}
            aria-current={!gptFocused && page === "aistudio" ? "page" : undefined}
            aria-description={connectionEvidenceLabel(matrix?.channels.google_studio, localRunning ? "本机监听就绪" : "未启动")}
            onClick={() => changePage("aistudio")}
          >
            <ChannelPageIcon page="aistudio" connected={localRunning} />
            <span>{bridgeChannelNames.local}</span>
            {(gptFocused || page !== "aistudio") && localPendingCount > 0 && (
              <span className="wb-page-badge" aria-label={`${localPendingCount} 项待审批`}>{localPendingCount}</span>
            )}
          </button>
          <button
            type="button"
            className={`wb-page-btn ${!gptFocused && isDeepSeek ? "active" : ""} ${deepseekRunning ? "is-open" : ""}`}
            aria-current={!gptFocused && isDeepSeek ? "page" : undefined}
            aria-description={connectionEvidenceLabel(matrix?.channels.deepseek_web, deepseekRunning ? "本机监听就绪" : "未启动")}
            onClick={() => changePage("deepseek")}
          >
            <ChannelPageIcon page="deepseek" connected={deepseekRunning} />
            <span>{bridgeChannelNames.deepSeek}</span>
            {(gptFocused || !isDeepSeek) && deepseekPendingCount > 0 && (
              <span className="wb-page-badge" aria-label={deepseekPendingCount + " 项待审批"}>{deepseekPendingCount}</span>
            )}
          </button>
          <button
            type="button"
            className={`wb-page-btn ${gptFocused ? "active" : ""} ${gptConnected ? "is-open" : ""}`}
            aria-current={gptFocused ? "page" : undefined}
            aria-description={connectionEvidenceLabel(gpt, gptConnected ? "隧道就绪" : gptConnecting ? "启动中" : gpt?.status === "reconnecting" ? "重连中" : "未就绪")}
            onClick={() => {
              setActiveModal(null);
              void focus("gpt_chat").catch((error) => setMessage(String(error), true));
            }}
          >
            <ChannelPageIcon page="gpt" connected={gptConnected} connecting={gptConnecting} />
            <span>GPT Chat</span>
            {!gptFocused && !!gpt?.pending.length && (
              <span className="wb-page-badge" aria-label={gpt.pending.length + " 项待审批"}>{gpt.pending.length}</span>
            )}
          </button>
        </nav>
      </header>
      {gptFocused ? <GptChannelPanel snapshot={gpt} nowMs={nowMs} busy={busy} run={(operation) => run(operation)} update={(patch) => updateChannel("gpt_chat", patch)} onOpenProjects={() => setActiveModal("projects")} setMessage={setMessage} /> : <>
      <ChannelWorkspaceBar folder={selectedFolder} permission={currentPerm} autoStart={currentAutoStart}
        shellEnabled={currentShellEnabled} busy={busy}
        onPermission={(mode) => void run(() => handleChangePermission(mode))}
        onAutoStart={updateAutoStart} onShell={updateShellEnabled}
        onOpenProjects={() => setActiveModal("projects")} />

      {statusUnavailable && !activeModal && (
        <p className="wb-detail" role="status">{matrixError || "暂时无法确认本地桥接状态，正在重试查询。"}</p>
      )}

      <div className="wb-page-body">
        {approvalsAndTasks}
        <ChannelStatusBar title={connectionEvidenceLabel(matrix?.channels[pageChannel[page]], page === "web" ? webStatusTitle : `${loopbackLabel} ${loopbackRunning ? "桥接已就绪" : "桥接未启动"}`)}
          dotClass={page === "web" ? webDotClass : loopbackRunning ? "status-ready" : "status-unknown"}
          running={page === "web" ? webRunning : loopbackRunning} busy={busy}
          startDisabled={page === "web" ? tailscaleEngine === "embedded" && invalidHostname : invalidLoopbackPort}
          onStart={() => void run(() => startBridge(channel))} onStop={() => void run(() => stopBridge(channel))}>
          {(page === "web" ? webRunning && webUrl : loopbackRunning && loopbackUrl) && (
            <button type="button" className="secondary wb-btn-sm" title={(page === "web" ? webUrl : loopbackUrl) ?? undefined}
              onClick={() => void copyConnection((page === "web" ? webUrl : loopbackUrl)!, false, channel, `${channel}-mcp-url`)}>
              {copiedKey === `${channel}-mcp-url` ? "已复制地址" : page === "web" ? "复制 MCP 地址" : "复制扩展连接地址"}
            </button>
          )}
        </ChannelStatusBar>
        {page === "web" ? <>
          {webRunning &&
            webTunnel?.state === "needs_login" &&
            webTunnel.authUrl && (
              <div className="wb-notice-banner">
                <span>
                  {webTunnel.detail || "需要在浏览器完成 Tailscale 节点登录"}
                </span>
                <div className="inline-actions">
                  <button
                    type="button"
                    className="primary wb-btn-sm"
                    disabled={busy}
                    onClick={() =>
                      void run(() =>
                        invoke<void>("gemini_web_open_url", {
                          url: webTunnel.authUrl,
                        }),
                      )
                    }
                  >
                    打开浏览器登录 Tailscale
                  </button>
                  <button
                    type="button"
                    className="secondary wb-btn-sm"
                    onClick={() => void copyText(webTunnel.authUrl!, "web-auth-url")}
                  >
                    {copiedKey === "web-auth-url" ? "已复制" : "复制登录链接"}
                  </button>
                </div>
              </div>
            )}

          {webRunning && webTunnel?.state === "reconnecting" && (
            <div className="wb-notice-banner">
              <span role="status">{webTunnel.detail || "正在重连 Tailscale 隧道"}</span>
              {reauthorizeButton}
            </div>
          )}

          {webRunning && webTunnel?.state === "error" && (
            <div className="fault-banner" role="alert">
              <div>
                <strong>连接异常</strong>
                <p>{webTunnel.detail || "Tailscale Funnel 启动失败"}</p>
              </div>
              <div className="inline-actions">
                {reauthorizeButton}
                <button type="button" className="secondary wb-btn-sm" onClick={() => setActiveModal("settings")}>
                  检查设置
                </button>
              </div>
            </div>
          )}


        </> : <>
          <div className="wb-context-strip" aria-label="打包项目上下文">
            <div className="wb-context-strip-left">
              <span className="wb-context-strip-title">打包项目上下文</span>
              <span className="wb-muted wb-small">导出 Markdown / 工作区速览</span>
            </div>
            <button
              type="button"
              className="secondary wb-btn-sm"
              disabled={busy}
              onClick={() => setActiveModal("context")}
            >
              打包上下文
            </button>
          </div>


        </>}
        {matrix?.channels[focusedChannelId]?.last_error && !(webRunning && page === "web" && webTunnel?.state === "error") && (
          <div className="fault-banner" role="alert"><div><strong>连接异常</strong><p>{matrix.channels[focusedChannelId]?.last_error}</p></div></div>
        )}
        {activityFeed}
      </div>
      </>}

      <WeBridgeModals
        activeModal={activeModal}
        onClose={() => {
          setMessage("");
          setActiveModal(null);
        }}
        channel={channel}
        loopbackChannel={loopbackChannel}
        page={page}
        isDeepSeek={isDeepSeek}
        selectedFolder={selectedFolder}
        loopbackFolder={loopbackFolder}
        savedFolders={savedFolders}
        rememberSelectedFolders={rememberSelectedFolders}
        busy={busy}
        toast={toast}
        setMessage={setMessage}
        run={run}
        selectFolder={gptFocused ? async (folder) => { await updateChannelConfig("gpt_chat", { workspace_path: folder, follow_global_workspace: false }); setActiveModal(null); } : selectFolder}
        removeFolder={removeFolder}
        saveFolder={saveFolder}
        setRememberFolders={(enabled) => void run(() => updateSharedSettings({ remember_folders: enabled }))}
        chooseOtherFolder={gptFocused ? async () => { const folder = await invoke<string | null>("gemini_web_choose_folder"); if (folder) { await updateChannelConfig("gpt_chat", { workspace_path: folder, follow_global_workspace: false }); setActiveModal(null); } } : chooseOtherFolder}
        webRunning={webRunning}
        loopbackRunning={loopbackRunning}
        webUrl={webUrl}
        loopbackUrl={loopbackUrl}
        startBridge={startBridge}
        stopBridge={stopBridge}
        gptFocused={gptFocused}
        gptSnapshot={gpt}
        gptDefaults={matrix?.global_defaults}
        onUpdateGpt={(patch) => updateChannel("gpt_chat", patch)}
        onRunGpt={run}
        onCopyText={copyText}
        onOpenGptGuide={() => {
          setActiveModal(null);
          setGptGuideOpen(true);
        }}
        currentPerm={currentPerm}
        currentShellEnabled={currentShellEnabled}
        currentShellAutoApprove={currentShellAutoApprove}
        updateShellEnabled={updateShellEnabled}
        updateShellAutoApprove={updateShellAutoApprove}
        updateAutoStart={updateAutoStart}
        allowListFiles={allowListFiles}
        wakeOnApproval={wakeOnApproval}
        currentAutoStart={currentAutoStart}
        tailscaleEngine={tailscaleEngine}
        tailscaleHostname={tailscaleHostname}
        invalidHostname={invalidHostname}
        tailscaleAuthKey={tailscaleAuthKey}
        loopbackPort={loopbackPort}
        invalidLoopbackPort={invalidLoopbackPort}
        extensionOrigin={extensionOrigin}
        deepseekExtensionOrigin={deepseekExtensionOrigin}
        currentPresets={currentPresets}
        approvedClients={approvedClients}
        staticCreds={staticCreds}
        changePermission={handleChangePermission}
        setAllowListFiles={(enabled) => void run(() => updateSharedSettings({ allow_list_files: enabled }))}
        setWakeOnApproval={(enabled) => void run(() => updateSharedSettings({ wake_on_approval: enabled }))}
        setTailscaleEngine={setTailscaleEngine}
        setTailscaleAuthKey={setTailscaleAuthKey}
        setTailscaleHostname={setTailscaleHostname}
        resetEmbeddedTailscale={resetEmbeddedTailscale}
        requestTailscaleReauthorization={requestTailscaleReauthorization}
        setLocalPort={setLocalPort}
        setDeepseekPort={setDeepseekPort}
        setExtensionOrigin={setExtensionOrigin}
        setDeepseekExtensionOrigin={setDeepseekExtensionOrigin}
        saveExtensionOrigin={saveExtensionOrigin}
        savePresets={savePresets}
        createStaticClient={createStaticClient}
        matrix={matrix}
        status={matrix ? null : initialStatus}
        idleLogs={[]}
        localIdleLogs={[]}
        deepseekIdleLogs={[]}
        statusUnavailable={statusUnavailable}
        surfaceTheme={surfaceTheme}
        onChangeSurfaceTheme={(nextTheme) => {
          setSurfaceTheme(nextTheme);
          applySurfaceTheme(nextTheme);
        }}
        copiedKey={copiedKey}
        copyConnection={copyConnection}
        onOpenProjectsModal={() => setActiveModal("projects")}
      />

      {gptGuideOpen && <GptTunnelWizardDialog snapshot={gpt} busy={busy} notice={toast}
        run={run}
        update={(patch) => updateChannel("gpt_chat", patch)}
        copy={(value) => copyText(value, "gpt")}
        setMessage={setMessage}
        close={() => { setGptGuideOpen(false); setMessage(""); }} />}
      {!activeModal && !gptGuideOpen && toast && (
        <div
          className={`wb-toast ${toast.isError ? "wb-toast-error" : ""}`}
          role={toast.isError ? "alert" : "status"}
        >
          <span>{toast.text}</span>
          <button
            type="button"
            className="wb-toast-close"
            aria-label="关闭提示"
            onClick={() => setToast(null)}
          >
            ×
          </button>
        </div>
      )}
    </main>
    </>
  );
}

export { GeminiWeb as WeBridge };
