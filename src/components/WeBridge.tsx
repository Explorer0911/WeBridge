import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useBridgeActions } from "../hooks/useBridgeActions";
import { useBridgeStatus } from "../hooks/useBridgeStatus";
import { useChannelProjection } from "../hooks/useChannelProjection";
import { ChannelPageIcon } from "./BrandIcons";
import { needsSetupWizard, SetupWizard, type GuideLink } from "./SetupWizard";
import {
  ActivityFeedSection,
  ApprovalsAndTasksSection,
  OAuthApprovalsSection,
} from "./WeBridgeActivityAndApprovals";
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
  shortPermissionLabels,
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
  const [page, setPage] = useState<WebBridgePage>(
    initialPage ?? "web",
  );
  const [activeModal, setActiveModal] = useState<WebBridgeModal>(initialModal);
  const {
    wizardStep: loadedWizardStep,
    setWizardStep,
    webFolder,
    setWebFolder,
    localFolder,
    setLocalFolder,
    deepseekFolder,
    setDeepseekFolder,
    recentFolders,
    setRecentFolders,
    rememberFolders,
    setRememberFolders,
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
    permissionLevel,
    setPermissionLevel,
    localPermissionLevel,
    setLocalPermissionLevel,
    deepseekPermissionLevel,
    setDeepseekPermissionLevel,
    shellEnabledByChannel,
    setShellEnabledByChannel,
    allowListFiles,
    setAllowListFiles,
    wakeOnApproval,
    setWakeOnApproval,
    autoStart,
    setAutoStart,
    localAutoStart,
    setLocalAutoStart,
    deepseekAutoStart,
    setDeepseekAutoStart,
    presets,
    setPresets,
    status,
    idleLogs,
    localIdleLogs,
    deepseekIdleLogs,
    statusUnavailable,
    nowMs,
    refresh,
    markPageSwitched,
  } = useBridgeStatus({
    initialStatus,
    initialModal,
    hasInitialPage: initialPage !== undefined,
  });

  const cyclePermissionLevel = () => {
    const order: PermissionLevel[] = ["approval", "autoRead", "directReadWrite"];
    const idx = order.indexOf(currentPerm);
    const next = order[idx >= 0 && idx + 1 < order.length ? idx + 1 : 0];
    void run(() => changePermission(next));
  };

  const updateAutoStart = (enabled: boolean) =>
    void run(async () => {
      const message = await invoke<string>("gemini_web_set_auto_start", { enabled, channel });
      (channel === "web" ? setAutoStart : isDeepSeek ? setDeepseekAutoStart : setLocalAutoStart)(enabled);
      setMessage(message);
    });

  const updateShellEnabled = (enabled: boolean) =>
    void run(async () => {
      const message = await invoke<string>("gemini_web_set_shell_enabled", { enabled, channel });
      setShellEnabledByChannel((current) => ({ ...current, [channel]: enabled }));
      setMessage(message);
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
    workspaceLabel,
    folderParent,
    projectName,
    savedFolders,
    rememberSelectedFolders,
    webPermission,
    localPermission,
    deepseekPermission,
    currentPerm,
    currentShellEnabled,
    webAutoStart,
    studioAutoStart,
    deepseekAutoStartFlag,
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
    recentChanges,
    activity,
    webDotClass,
    webConnected,
    webConnecting,
    webStatusTitle,
  } = useChannelProjection({
    page,
    status,
    webFolder,
    localFolder,
    deepseekFolder,
    recentFolders,
    rememberFolders,
    tailscaleEngine,
    tailscaleHostname,
    localPort,
    deepseekPort,
    permissionLevel,
    localPermissionLevel,
    deepseekPermissionLevel,
    shellEnabledByChannel,
    autoStart,
    localAutoStart,
    deepseekAutoStart,
    presets,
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
    webPermission,
    localPermission,
    deepseekPermission,
    allowListFiles,
    wakeOnApproval,
    webAutoStart,
    studioAutoStart,
    deepseekAutoStartFlag,
    rememberSelectedFolders,
    extensionOrigin,
    deepseekExtensionOrigin,
    setWebFolder,
    setLocalFolder,
    setDeepseekFolder,
    setRecentFolders,
    setExtensionOrigin,
    setDeepseekExtensionOrigin,
    setPermissionLevel,
    setLocalPermissionLevel,
    setDeepseekPermissionLevel,
    setPresets,
  });

  const canReauthorizeFromBanner =
    tailscaleEngine === "embedded" && (status?.tailscaleEngine ?? tailscaleEngine) === "embedded";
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

  if (wizardStep !== null) {
    return (
      <SetupWizard
        key={channel}
        step={wizardStep}
        channel={channel}
        folder={selectedFolder}
        permission={currentPerm}
        shellEnabled={currentShellEnabled}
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
        onChooseFolder={() => void run(chooseOtherFolder)}
        onPermission={(mode) => void run(() => changePermission(mode))}
        onToggleShellEnabled={updateShellEnabled}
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
            <button type="button" className="ghost wb-nav-action" onClick={openWizard}>接入向导</button>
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
            className={`wb-page-btn ${page === "web" ? "active" : ""}`}
            aria-current={page === "web" ? "page" : undefined}
            aria-description={webStatusTitle}
            onClick={() => changePage("web")}
          >
            <ChannelPageIcon page="web" connected={webConnected} connecting={webConnecting} />
            <span>{bridgeChannelNames.web}</span>
            {page !== "web" && webPendingCount > 0 && (
              <span className="wb-page-badge" aria-label={`${webPendingCount} 项待审批`}>{webPendingCount}</span>
            )}
          </button>
          <button
            type="button"
            className={`wb-page-btn ${page === "aistudio" ? "active" : ""}`}
            aria-current={page === "aistudio" ? "page" : undefined}
            aria-description={localRunning ? "已连接" : "未连接"}
            onClick={() => changePage("aistudio")}
          >
            <ChannelPageIcon page="aistudio" connected={localRunning} />
            <span>{bridgeChannelNames.local}</span>
            {page !== "aistudio" && localPendingCount > 0 && (
              <span className="wb-page-badge" aria-label={`${localPendingCount} 项待审批`}>{localPendingCount}</span>
            )}
          </button>
          <button
            type="button"
            className={"wb-page-btn" + (isDeepSeek ? " active" : "")}
            aria-current={isDeepSeek ? "page" : undefined}
            aria-description={deepseekRunning ? "已连接" : "未连接"}
            onClick={() => changePage("deepseek")}
          >
            <ChannelPageIcon page="deepseek" connected={deepseekRunning} />
            <span>{bridgeChannelNames.deepSeek}</span>
            {!isDeepSeek && deepseekPendingCount > 0 && (
              <span className="wb-page-badge" aria-label={deepseekPendingCount + " 项待审批"}>{deepseekPendingCount}</span>
            )}
          </button>
        </nav>

      </header>

      <section className="wb-workspace-bar" aria-label={workspaceLabel}>
        <div className="wb-workspace-badges" role="group" aria-label="当前策略">
          <button
            type="button"
            disabled={busy}
            className={"wb-workspace-badge" + (currentPerm === "approval" ? "" : " wb-badge-info")}
            aria-label={`当前权限：${shortPermissionLabels[currentPerm]}，点击切换`}
            title={`当前权限：${shortPermissionLabels[currentPerm]}（点击循环切换：读写审批 / 仅写审批 / 直接读写）`}
            onClick={cyclePermissionLevel}
          >
            {shortPermissionLabels[currentPerm]}
          </button>
          <button
            type="button"
            disabled={busy}
            className={"wb-workspace-badge wb-badge-toggle" + (currentAutoStart ? " is-on" : "")}
            aria-pressed={currentAutoStart}
            aria-label={currentAutoStart ? "自动桥接：开" : "自动桥接：关"}
            title={currentAutoStart ? "自动桥接：开" : "自动桥接：关"}
            onClick={() => updateAutoStart(!currentAutoStart)}
          >
            自动桥接
          </button>
          <button
            type="button"
            disabled={busy}
            className={"wb-workspace-badge wb-badge-toggle" + (currentShellEnabled ? " is-on wb-badge-warning" : "")}
            aria-pressed={currentShellEnabled}
            aria-label={currentShellEnabled ? "启用Shell：开" : "启用Shell：关"}
            title={currentShellEnabled ? "启用Shell：开" : "启用Shell：关"}
            onClick={() => updateShellEnabled(!currentShellEnabled)}
          >
            启用Shell
          </button>
        </div>
        <div className="wb-workspace-directory">
          <strong className="wb-workspace-heading">{workspaceLabel}</strong>
          {selectedFolder ? (
            <span className="wb-workspace-path" title={selectedFolder} aria-label={selectedFolder}>
              {folderParent && <span className="wb-workspace-parent" dir="rtl"><bdi dir="ltr">{folderParent}</bdi></span>}
              <strong className="wb-workspace-project">{projectName}</strong>
            </span>
          ) : (
            <span className="wb-workspace-path wb-muted">尚未选择工作目录</span>
          )}
          <button
            type="button"
            className="ghost wb-workspace-switch"
            aria-label={"切换 " + workspaceLabel}
            disabled={busy}
            onClick={() => setActiveModal("projects")}
          >
            切换
          </button>
        </div>
      </section>

      {statusUnavailable && !activeModal && (
        <p className="wb-detail" role="status">暂时无法确认本地桥接状态，正在重试查询。</p>
      )}

      {page === "web" ? (
        <div className="wb-page-body">
          {approvalsAndTasks}
          <div className="wb-status-hero">
            <div className="wb-status-hero-left">
              <span
                className={`service-status-dot ${webDotClass}`}
                aria-hidden="true"
              />
              <span className="wb-status-title">{webStatusTitle}</span>
            </div>
            <div className="inline-actions wb-service-controls">
              {webRunning && webUrl && (
                <button type="button" className="secondary wb-btn-sm" title={webUrl}
                  onClick={() => void copyConnection(webUrl, false, "web", "web-mcp-url")}>
                  {copiedKey === "web-mcp-url" ? "已复制地址" : "复制 MCP 地址"}
                </button>
              )}
              {webRunning ? (
                <button type="button" className="secondary service-stop wb-btn-sm" disabled={busy}
                  onClick={() => void run(() => stopBridge("web"))}>停止桥接</button>
              ) : (
                <button type="button" className="primary wb-btn-sm"
                  disabled={busy || (tailscaleEngine === "embedded" && invalidHostname)}
                  onClick={() => void run(() => startBridge("web"))}>
                  启动桥接
                </button>
              )}
            </div>
          </div>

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

          {activityFeed}
        </div>
      ) : (
        <div className="wb-page-body">
          {approvalsAndTasks}
          <div className="wb-status-hero">
            <div className="wb-status-hero-left">
              <span
                className={`service-status-dot ${loopbackRunning ? "status-ready" : "status-unknown"}`}
                aria-hidden="true"
              />
              <span className="wb-status-title">
                {loopbackLabel} {loopbackRunning ? "桥接已就绪" : "桥接未启动"}
              </span>
            </div>
            <div className="inline-actions wb-service-controls">
              {loopbackRunning ? (
                <>
                  {loopbackUrl && (
                    <button
                      type="button"
                      className="secondary wb-btn-sm"
                      title={loopbackUrl}
                      onClick={() => void copyConnection(loopbackUrl, false, loopbackChannel, `${loopbackChannel}-mcp-url`)}
                    >
                      {copiedKey === `${loopbackChannel}-mcp-url` ? "已复制地址" : "复制扩展连接地址"}
                    </button>
                  )}
                  <button
                    type="button"
                    className="secondary service-stop wb-btn-sm"
                    disabled={busy}
                    onClick={() => void run(() => stopBridge(loopbackChannel))}
                  >
                    停止桥接
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  className="primary wb-btn-sm"
                  disabled={busy || invalidLoopbackPort}
                  onClick={() => void run(() => startBridge(loopbackChannel))}
                >
                  启动桥接
                </button>
              )}
            </div>
          </div>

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

          {activityFeed}
        </div>
      )}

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
        selectFolder={selectFolder}
        removeFolder={removeFolder}
        saveFolder={saveFolder}
        setRememberFolders={setRememberFolders}
        chooseOtherFolder={chooseOtherFolder}
        webRunning={webRunning}
        loopbackRunning={loopbackRunning}
        startBridge={startBridge}
        currentPerm={currentPerm}
        currentShellEnabled={currentShellEnabled}
        updateShellEnabled={updateShellEnabled}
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
        changePermission={changePermission}
        setAllowListFiles={setAllowListFiles}
        setWakeOnApproval={setWakeOnApproval}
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
        status={status}
        idleLogs={idleLogs}
        localIdleLogs={localIdleLogs}
        deepseekIdleLogs={deepseekIdleLogs}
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

      {!activeModal && toast && (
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
