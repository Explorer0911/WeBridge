# Changelog

记录 WeBridge 当前桌面应用的用户可见变更。上游版本记录保留在文末。

## [2.0.2] - 2026-12-17

**应用版本** `2.0.2`

- 显式补全全部 MCP 工具的 `destructiveHint` 注解，明确区分只读工具、可逆写入工具与高风险操作，并新增对应单元测试。
- 收敛公开源码库发布范围，仅保留核心源码、构建配置、主文档与实际引用图标，移除内部打包脚本与预置大体积运行时文件。
- 修复 `runtime_benchmark.rs` 的 Clippy 常量断言告警与 `build.rs` 代码格式问题，更新 UI 预览图。

## [2.0.1] - 2026-12-12

**应用版本** `2.0.1`

- 重构中英文 README，补充四个平台的首次接入教程、连接架构图、权限与故障排查说明。

- Windows x64 提供单文件便携构建与 NSIS 安装包构建。
- Gemini Web 通过 Tailscale Funnel 和 OAuth 连接，支持内置及系统 Tailscale。Google Studio 与 DeepSeek Web 通过独立的浏览器扩展回环通道接入。
- GPT Chat 新增独立回环 MCP 入口，通过 OpenAI Secure MCP Tunnel 接入。四条通道可并行运行，分别维护工作目录、权限、会话、审批、撤销与流水，支持批量启停和聚合诊断。
- 新增上下文打包、工作区速览、文件批量读取、符号大纲与只读 Git 查询。
- 移除早期 Antigravity 配对连接器。
- 增加 PowerShell 桌面审批与异步预设任务。预设任务支持增量输出、取消和重复执行防护。同一身份重连可查询原任务，持久化记录恢复后不会自动重跑中断命令。
- 生产前端产物输出至 `dist/`，提供 `npm run dev:app` 与 `start-webridge.cmd` 统一开发启动入口。便携包和 NSIS 构建在准备资源前校验应用版本（含 `Cargo.lock`）及现役资源清单。

- 现役四通道网关独立运行，移除历史 Python MCP、旧控制面及权限代理的源码、编译入口和发布资源；保留工作区安全校验及 Windows 子进程生命周期管理。

- 四通道统一使用版本化配置表与运行快照；移除旧三通道重复配置持久化和独立状态查询。保留旧配置读取迁移，损坏配置拒绝覆盖。

- 统一四通道启停、权限与工作区修改接口，移除旧启动表单；公共设置、状态栏、工作目录弹窗及 GPT 凭据编辑复用组件。页面和诊断直接使用四通道快照，恢复扩展接入状态并修复扩展 ID 草稿与保存值混用问题。

- 运行机制：统一带序号的通道变更事件，按需刷新受影响的通道，查询最多一个执行中批次和一个合并待处理批次；事件缺失或窗口恢复时全量对账。运行快照在全局槽锁外读取网关与认证状态。停止监听时主动关闭连接、回收线程，并在槽锁外析构旧运行实例。每个现役预设任务注册表设 8 MiB 输出缓存预算，容量不足时优先压缩最早完成任务的输出尾部，保留原始字节偏移及丢失字节提示。

- GPT Tunnel：增加独立进程监督与恢复状态，启动等待超时不再终止仍存活的客户端；使用内置 0.0.11 的本地就绪及成功轮询指标判定状态。异常退出后有限次数退避重启，HTTP 401/403/404 不自动重启，429 退出后至少等待 60 秒。停止时回收进程及读取线程，诊断仅提取安全的状态信息。内置 Tailscale 改为事件阻塞等待，系统 Tailscale 使用可中断定时等待。

- 增加 C6 独立 Release 本地运行基准（测试专用）：四通道 MCP 读取、快照构造与序列化对照、连接回收和 Windows 进程资源采样；增加内置 Tunnel Client 的合成控制面资源测试。基准不访问真实隧道服务、凭据或生产配置。

- C6 桌面基准发现 Windows 最小化时 document.hidden 可能仍为 false；状态调度补充原生 isMinimized 检查、窗口焦点/尺寸变化及恢复全量对账。新增隔离桌面、反复启停和 Tunnel 启动对照基准（测试专用）。

- 修复 Windows 验证路径句柄转换 File 时遗忘整个结构造成的 PathBuf 泄漏，改为仅转移句柄所有权；20轮存活分配回归稳定。补充窗口 isMinimized 只读 ACL，实际最小化跨20秒轮询周期时无矩阵查询、恢复后完整对账，强化桌面基准报告验收。

- D 阶段：严格 Clippy（含 runtime-bench）零警告，179 项 Rust、41 项前端及 12 项构建脚本回归通过；发行脚本增加独立输出位置、便携包和 NSIS 逐文件 SHA-256 审计，确认未混入历史 broker 或基准程序。2.0.1 本机发行候选构建通过，未签名、未安装、未完成真实平台联调。

- E1：Cargo 默认缓存迁至 `.build/cargo/`，工具准备临时目录迁至 `.build/resources/`，正式 Tailscale/Toolbox 资源独立于缓存。精简 dev/test 调试信息并关闭增量缓存，增加 `npm run clean:build`；历史验收记录与冻结产物独立保存。

- E2：便携启动器内嵌文件 SHA-256 清单，正常启动校验并修复未使用的损坏缓存；串行化解包、保留当前及近期历史版本并保护运行中的缓存。支持 --background，系统自启动指向便携启动器，后台次实例不唤醒主窗口。采用退出后原路径替换的手动更新方式。

- E3：预设异步任务增加按通道/工作区/认证范围隔离的持久化归档。stdout/stderr 各保存前 4 MiB 原始字节，内存保留近期尾部，分页报告缺口；每通道最多 32 条、7 天保留期（启动及新任务时清理）。先保存任务元数据再执行，终态同步落盘；重启可恢复历史记录并按 request_key 去重，未完成记录标记 interrupted，绝不自动重跑。任务最长超时从 3600 s 调整至 86400 s。显式停止或应用退出仍回收 Windows Job，不承诺脱离 WeBridge 进程继续执行。

- E3.2：新增 start_powershell_task，接入 E3 任务归档及同一状态查询/取消接口；保留同步 run_powershell。人工审批任务先持久化为 awaiting_approval，仅明确批准后执行，拒绝/取消/重启不重放命令；命令指纹用于去重，关闭 Shell 取消异步 Shell 任务。同步和异步 Shell 共用原执行并发限制。

- E4：增加通道运行期五层连接诊断及被动请求/会话/工具响应统计，区分保存会话和实际通信证据；GPT 控制面轮询指标与 MCP 错误独立呈现。沿用既有矩阵刷新和控制面探测，不增加网络轮询，不保存凭据或请求内容。

- E5：统一同步命令与审批后执行的身份/类型取消标记；限制权限时取消旧执行、撤销旧审批，关闭 Shell 同时取消同步与异步 Shell，关闭自动批准撤销已取得执行授权的 Shell，更新预设列表取消旧预设。OAuth 鉴权分发与撤销按网关→OAuth 顺序串行化，撤销单个客户端同步取消其命令、待审批、会话；不影响其他客户端。

## 上游 WeBridge 历史

### [0.1.5] - 2026-09-03

- 本机 MCP 入口增加每实例认证；公开资源标识改用密码学随机数，执行接管必须满足原 owner 已离线及一次性转移凭证校验。
- 修复排队请求取消、服务停止后迟到执行，以及工作流和 detached command 的跨 Session 隔离。
- DOCX 局部编辑保留原 ZIP 文档包及未修改内容；不能保真的编辑明确拒绝。多文件 Patch 暂时明确拒绝，避免无崩溃恢复保证的部分提交。
- 修复权限降级时的 Broker 清理、启动权限投影、前端旧快照与结构化错误展示，以及 Git 特殊文件名解析。
- 收紧 Windows 子进程句柄继承和 WebView 内容安全策略；增加使用端黑盒、排队取消、文档保真和前后端合同回归。

### [0.1.4] - 2026-09-01

- 将 `document_workflow` 收敛为 `inspect / search / create / edit / convert / rebuild` 六个稳定 action，并统一经过 typed `DocumentIR`。
- 文档局部编辑仅保留 replace、insert-before、insert-after、delete 四种原子操作；编辑和整体重建均使用 SHA-256 乐观并发保护。
- 增加原生 DOCX 创建、读取、搜索和编辑，以及 PDF 读取、搜索和转 TXT/Markdown；不支持的有损修改会明确拒绝。
- 修复启动和恢复期间权限、工作区、活动与故障投影不一致的问题，使前端继续只消费同一 revision 的后端快照。

### [0.1.3] - 2026-08-23

- 完成本轮 schema44 控制面缺陷修复，并将公开工具 API 提升至 revision 47；统一架构验收仍以项目状态记录为准。
- 修复 durable workflow 与 detached command 跨 MCP Session 的恢复、观察和定向取消。
- 统一 Task/Execution 终态、权限 Desired/Observed/Effective 投影及 workspace Path Authority。
- 修复 filesystem 根目录访问、默认递归搜索、Git/document/output 错误分类和控制调用时间预算。
- 五屏引导改为读取 revisioned 后端权限真相；更新检查和 GitHub Releases 返回类型化结果并固定官方发布源。
- 重构本地/CI 测试基座并新增 ChatGPT 侧双 Session 黑盒回归。

### [0.1.2] - 2026-08-21

### Improved
- Multiple MCP sessions and app windows now share bounded, fair work scheduling while retaining session-scoped request and cancellation isolation.
- Detached commands and long-running tasks now keep stable identities and converge to explicit terminal outcomes across disconnects and runtime restarts.
- Permission and workspace changes now reconcile desired and observed state before exposing effective authority, preventing partially applied control-plane state.
- The app now renders one revisioned live-state snapshot, including scheduler pressure and actionable faults, without guessing task completion or runtime activity.

### Reliability
- Runtime restart recovery marks orphaned executions as lost and preserves unaffected sessions and tasks.
- Lock contention and unavailable observations are reported as stale or unavailable instead of fabricated running state.

### [0.1.1] - 2026-08-21

### Added
- Added a structured `filesystem` tool for common file operations such as listing, reading, writing, searching, copying, moving, deleting, and hashing files without relying on ad-hoc Shell commands.

### Improved
- Multiple MCP clients can now stay connected at the same time without a new session invalidating an existing one.
- Long-running and interrupted tasks now converge to a reliable terminal state instead of remaining permanently stuck as running or waiting.
- Packaged background runtime, Tunnel, recovery, autostart, and managed command paths run without unwanted visible console windows.
- Windows development command compatibility was improved, including ordinary workspace cleanup such as `rmdir /s /q`.

### Security
- Hardened Elevated filesystem authorization against hard-link, junction/reparse, final-object identity, race, and control-plane alias bypasses.
- Tightened Elevated process/Shell authorization so unreviewable administrator execution cannot bypass WeBridge control-plane protections.
- Runtime API Key remains in Windows Credential Manager and is removed by the uninstaller.
- Release provenance is now bound to a fresh installer build instead of allowing an older installer to be relabeled as the current source revision.

> Release notes intentionally describe user-visible behavior rather than raw commit history.
