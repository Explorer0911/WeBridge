import type { ChannelId } from "../hooks/useChannelMatrix";
import { invoke } from "@tauri-apps/api/core";
import { collapseDiffContext, computeLineDiff } from "./webBridgeDiff";
import { ActivityLogRow } from "./ActivityLogRow";
import {
  actionLabels,
  formatLogTime,
  formatRemaining,
  type BridgeChannel,
  type FileChangeRecord,
  type LogEntry,
  type PendingOAuth,
  type Preview,
  type WebBridgeStatus,
} from "./webBridgeTypes";

export type ActivityFeedEntry =
  | { kind: "tool"; at: number; log: LogEntry; index: number }
  | { kind: "change"; at: number; change: FileChangeRecord };

export function OAuthApprovalsSection(props: {
  visible: boolean;
  pendingOAuth: PendingOAuth[];
  nowMs: number;
  busy: boolean;
  run: (operation: () => Promise<unknown>) => Promise<void>;
  setMessage: (text: string, isError?: boolean) => void;
}) {
  const { visible, pendingOAuth, nowMs, busy, run, setMessage } = props;
  if (!visible || pendingOAuth.length === 0) return null;

  return (
    <section className="wb-urgent-section" aria-label="待确认的 OAuth 登录">
      <div className="wb-section-head">
        <h3>待你确认的 OAuth 登录（{pendingOAuth.length}）</h3>
      </div>
      {pendingOAuth.map((req) => (
        <div className="wb-oauth-card" key={req.reqId}>
          <div className="wb-oauth-top">
            <div>
              <strong>{req.clientName}</strong>
              <span className="wb-muted"> · 回调域名 {req.redirectHost}</span>
            </div>
            <span className="wb-countdown">
              剩余 {formatRemaining(req.expiresAtMs, nowMs)}
            </span>
          </div>
          <div className="wb-oauth-code-row">
            <span className="wb-muted">核对浏览器页面授权码：</span>
            <code className="wb-verify-code">{req.verifyCode}</code>
          </div>
          <div className="wb-muted wb-small">
            权限范围：<code>{req.scope}</code>
            {req.isLoopback ? " · 注意：此应用使用本机回环回调地址" : ""}
          </div>
          <div className="inline-actions wb-actions-top">
            <button
              className="secondary wb-btn-sm"
              type="button"
              disabled={busy}
              onClick={() =>
                void run(async () =>
                  setMessage(
                    await invoke<string>("gemini_web_oauth_decide", {
                      reqId: req.reqId,
                      approve: false,
                    }),
                  ),
                )
              }
            >
              拒绝
            </button>
            <button
              className="primary wb-btn-sm"
              type="button"
              disabled={busy}
              onClick={() =>
                void run(async () =>
                  setMessage(
                    await invoke<string>("gemini_web_oauth_decide", {
                      reqId: req.reqId,
                      approve: true,
                    }),
                  ),
                )
              }
            >
              批准登录
            </button>
          </div>
        </div>
      ))}
    </section>
  );
}

export function ApprovalsAndTasksSection(props: {
  channel: BridgeChannel | ChannelId;
  presetTasks: NonNullable<WebBridgeStatus["presetTasks"]>;
  pendingOAuth: PendingOAuth[];
  pendingFiles: Preview[];
  expandedApproval: string | null;
  setExpandedApproval: (id: string | null) => void;
  fullTextMode: Record<string, boolean>;
  setFullTextMode: (updater: (prev: Record<string, boolean>) => Record<string, boolean>) => void;
  nowMs: number;
  busy: boolean;
  run: (operation: () => Promise<unknown>) => Promise<void>;
  setMessage: (text: string, isError?: boolean) => void;
}) {
  const {
    channel,
    presetTasks,
    pendingOAuth,
    pendingFiles,
    expandedApproval,
    setExpandedApproval,
    fullTextMode,
    setFullTextMode,
    nowMs,
    busy,
    run,
    setMessage,
  } = props;

  return (
    <>
      {presetTasks.length > 0 && (
        <section className="wb-card" aria-label="工程任务">
          <div className="wb-card-top">
            <h3 className="wb-card-title">工程任务（{presetTasks.length}）</h3>
          </div>
          {presetTasks.map((task) => (
            <div className="wb-folder-row" key={task.task_id}>
              <div>
                <strong>{task.preset}</strong>
                <span className="wb-muted wb-small">
                  {" · "}
                  {task.cancellation_requested && !task.terminal
                    ? "正在取消"
                    : ({
                        awaiting_approval: "待审批",
                        starting: "启动中",
                        running: "运行中",
                        succeeded: "成功",
                        failed: "失败",
                        cancelled: "已取消",
                        rejected: "已拒绝",
                        timed_out: "超时",
                        interrupted: "运行中断（未重跑）",
                      })[task.state]}
                  {task.exit_code !== null ? " · exit " + task.exit_code : ""}
                  {" · 输出 "}
                  {Math.round((task.stdout_bytes + task.stderr_bytes) / 1024)} KiB
                </span>
              </div>
              {!task.terminal && (
                <button
                  type="button"
                  className="secondary wb-btn-sm"
                  disabled={busy || task.cancellation_requested}
                  onClick={() =>
                    void run(async () => {
                      await invoke("gemini_web_cancel_preset_task", {
                        taskId: task.task_id,
                        channel,
                      });
                      setMessage("已请求取消任务");
                    })
                  }
                >
                  取消任务
                </button>
              )}
            </div>
          ))}
        </section>
      )}

      <OAuthApprovalsSection
        visible={channel === "web"}
        pendingOAuth={pendingOAuth}
        nowMs={nowMs}
        busy={busy}
        run={run}
        setMessage={setMessage}
      />

      {pendingFiles.length > 0 && (
        <section className="wb-urgent-section" aria-label="待确认的操作">
          <div className="wb-section-head">
            <h3>
              {pendingFiles.some((p) => p.action === "shell")
                ? `待你确认的操作（${pendingFiles.length}）`
                : `待你确认的文件操作（${pendingFiles.length}）`}
            </h3>
            <div className="inline-actions">
              <button
                className="secondary wb-mini-btn"
                type="button"
                disabled={busy}
                onClick={() =>
                  void run(async () =>
                    setMessage(
                      await invoke<string>("gemini_web_review_all", {
                        approve: false,
                        channel,
                      }),
                    ),
                  )
                }
              >
                全部拒绝
              </button>
              {pendingFiles.some((p) => p.action !== "shell") && (
                <button
                  className="primary wb-mini-btn"
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    void run(async () =>
                      setMessage(
                        await invoke<string>("gemini_web_review_all", {
                          approve: true,
                          channel,
                        }),
                      ),
                    )
                  }
                >
                  全部批准
                </button>
              )}
            </div>
          </div>
          {pendingFiles.map((p) => {
            const isOpen =
              expandedApproval === p.id || (expandedApproval === null && p.action === "shell");
            const showFull = Boolean(fullTextMode[p.id]);
            const diffRows =
              isOpen && p.action === "replace" && p.before !== null && p.after !== null
                ? collapseDiffContext(computeLineDiff(p.before, p.after))
                : null;
            return (
              <div className="wb-ticket-card" key={p.id}>
                <div className="wb-ticket-head">
                  <button
                    className="wb-ticket-toggle"
                    type="button"
                    onClick={() => setExpandedApproval(isOpen ? null : p.id)}
                  >
                    <span className={`wb-action-tag wb-action-${p.action}`}>
                      {actionLabels[p.action]}
                    </span>
                    <code className="wb-ticket-path">
                      {p.action === "shell" ? `目录: ${p.path}` : p.path}
                    </code>
                  </button>
                  <span className="wb-countdown">
                    {formatRemaining(p.expiresAtMs, nowMs)}
                  </span>
                </div>

                {isOpen && (
                  <div className="wb-ticket-body">
                    {diffRows && !showFull ? (
                      <>
                        <div className="wb-diff-bar">
                          <span>代码变更对比（仅展示修改上下文）</span>
                          <button
                            className="ghost wb-mini-btn"
                            type="button"
                            onClick={() =>
                              setFullTextMode((m) => ({ ...m, [p.id]: true }))
                            }
                          >
                            查看完整前后文本
                          </button>
                        </div>
                        <div className="wb-diff-view">
                          {diffRows.map((row, idx) =>
                            row.kind === "hunk" ? (
                              <div className="wb-diff-hunk" key={`h-${idx}`}>
                                ⋯ 省略 {row.omitted} 行未变更内容 ⋯
                              </div>
                            ) : (
                              <div
                                className={`wb-diff-line wb-diff-${row.kind}`}
                                key={`l-${idx}`}
                              >
                                <span className="wb-diff-ln">{row.oldLine ?? ""}</span>
                                <span className="wb-diff-ln">{row.newLine ?? ""}</span>
                                <span className="wb-diff-sign">
                                  {row.kind === "add"
                                    ? "+"
                                    : row.kind === "del"
                                      ? "-"
                                      : " "}
                                </span>
                                <span className="wb-diff-text">{row.text}</span>
                              </div>
                            ),
                          )}
                        </div>
                      </>
                    ) : (
                      <>
                        {p.action === "replace" && (
                          <div className="wb-diff-bar">
                            <span>完整文本对比</span>
                            <button
                              className="ghost wb-mini-btn"
                              type="button"
                              onClick={() =>
                                setFullTextMode((m) => ({ ...m, [p.id]: false }))
                              }
                            >
                              返回行级 Diff
                            </button>
                          </div>
                        )}
                        {p.before !== null && (
                          <>
                            <p className="wb-pre-label">
                              {p.action === "read" ? "将发送给 Gemini 的完整文本" : "修改前"}
                            </p>
                            <pre className="wb-pre">{p.before}</pre>
                          </>
                        )}
                        {p.after !== null && (
                          <>
                            <p className="wb-pre-label">
                              {p.action === "shell"
                                ? `将在工作区子目录 ${p.path} 执行的 PowerShell 命令`
                                : "将写入的文本"}
                            </p>
                            <pre className="wb-pre">{p.after}</pre>
                          </>
                        )}
                      </>
                    )}

                    <div className="inline-actions wb-actions-top">
                      <button
                        className="secondary wb-btn-sm"
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          void run(async () =>
                            setMessage(
                              await invoke<string>("gemini_web_review", {
                                id: p.id,
                                approve: false,
                                channel,
                              }),
                            ),
                          )
                        }
                      >
                        拒绝
                      </button>
                      <button
                        className="primary wb-btn-sm"
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          void run(async () =>
                            setMessage(
                              await invoke<string>("gemini_web_review", {
                                id: p.id,
                                approve: true,
                                channel,
                              }),
                            ),
                          )
                        }
                      >
                        {p.action === "shell"
                          ? "批准执行"
                          : `确认${p.action === "read" ? "分享" : "写入"}`}
                      </button>
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </section>
      )}
    </>
  );
}

export function ActivityFeedSection(props: {
  channel: BridgeChannel | ChannelId;
  activity: ActivityFeedEntry[];
  expandedChange: string | null;
  setExpandedChange: (id: string | null) => void;
  busy: boolean;
  run: (operation: () => Promise<unknown>) => Promise<void>;
  setMessage: (text: string, isError?: boolean) => void;
}) {
  const { channel, activity, expandedChange, setExpandedChange, busy, run, setMessage } = props;

  return (
    <section className="wb-feed-section" aria-label="运行活动与文件变更">
      <div className="wb-feed-toolbar">
        <h2>实时流水</h2>
      </div>
      <div className="wb-activity-list" role="log" aria-label="工具调用与文件变更">
        {activity.length === 0 ? (
          <div className="wb-feed-empty">
            <span className="wb-feed-empty-icon" aria-hidden="true" />
            <p>暂无工具调用或文件变更。</p>
          </div>
        ) : (
          activity.map((entry) => {
            if (entry.kind === "tool") {
              return (
                <ActivityLogRow
                  key={channel + ":" + (entry.log.detailsId ?? entry.at + ":" + entry.index)}
                  log={entry.log}
                />
              );
            }
            const chg = entry.change;
            const openDiff = expandedChange === chg.id;
            const rows = openDiff
              ? collapseDiffContext(computeLineDiff(chg.before ?? "", chg.after))
              : null;
            const tagKind =
              chg.action === "create"
                ? "create"
                : chg.action === "delete"
                  ? "delete"
                  : "replace";
            return (
              <div className="wb-change-item" key={chg.id}>
                <div className="wb-change-row">
                  <span className="wb-act-time">{formatLogTime(chg.createdAtMs, false)}</span>
                  <button
                    type="button"
                    className="wb-ticket-toggle"
                    aria-expanded={openDiff}
                    onClick={() => setExpandedChange(openDiff ? null : chg.id)}
                  >
                    <span className={`wb-action-tag wb-action-${tagKind}`}>
                      {actionLabels[chg.action]}
                    </span>
                    <code className="wb-ticket-path">{chg.path}</code>
                  </button>
                  {chg.reverted ? (
                    <span className="wb-reverted-tag">已撤销</span>
                  ) : (
                    <button
                      type="button"
                      className="secondary wb-mini-btn"
                      disabled={busy}
                      onClick={() =>
                        void run(async () =>
                          setMessage(
                            await invoke<string>("gemini_web_revert_change", {
                              id: chg.id,
                              channel,
                            }),
                          ),
                        )
                      }
                    >
                      撤销
                    </button>
                  )}
                </div>
                {rows && (
                  <div className="wb-ticket-body">
                    <div className="wb-diff-view">
                      {rows.map((row, idx) =>
                        row.kind === "hunk" ? (
                          <div className="wb-diff-hunk" key={`ch-${idx}`}>
                            ⋯ 省略 {row.omitted} 行未变更内容 ⋯
                          </div>
                        ) : (
                          <div
                            className={`wb-diff-line wb-diff-${row.kind}`}
                            key={`cl-${idx}`}
                          >
                            <span className="wb-diff-ln">{row.oldLine ?? ""}</span>
                            <span className="wb-diff-ln">{row.newLine ?? ""}</span>
                            <span className="wb-diff-sign">
                              {row.kind === "add"
                                ? "+"
                                : row.kind === "del"
                                  ? "-"
                                  : " "}
                            </span>
                            <span className="wb-diff-text">{row.text}</span>
                          </div>
                        ),
                      )}
                    </div>
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </section>
  );
}
