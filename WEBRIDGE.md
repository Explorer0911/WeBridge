# WeBridge 使用指南

WeBridge 是 Windows x64 本地桥接工具。当前界面有四条可并行运行、独立启停的通道。首次使用请先阅读 [README](README.md) 的完整接入教程，本指南补充配置、运行机制和开发细节。

| 页签 | 连接方式 | 默认 MCP 地址 |
| --- | --- | --- |
| Gemini Web | Tailscale Funnel 公网 HTTPS 与 OAuth | 使用界面显示的实际 `.ts.net/mcp` 地址 |
| Google Studio（Google AI Studio） | 浏览器 MCP 扩展与本机回环 | `http://127.0.0.1:38450/mcp` |
| DeepSeek Web（界面显示 Deepseek Web） | 浏览器 MCP 扩展与独立本机回环 | `http://127.0.0.1:38451/deepseek/mcp` |
| GPT Chat | OpenAI Secure MCP Tunnel 客户端与本机回环 | `http://127.0.0.1:38452/mcp`（默认） |

四个通道独立保存工作目录、权限、自启和命令行设置。审批队列、撤销和实时流水按通道隔离。常用目录可以跨通道选取。

## Gemini Web 公网桥接

1. 在 Gemini 网页版确认账号具备自定义应用入口。可参阅 [Google 自定义应用资格说明](https://support.google.com/gemini/answer/17209137?hl=en)。
2. 在 WeBridge 的 Gemini Web 页选择授权目录，并在「设置」选择内置或系统 Tailscale。点击「启动桥接」，按需完成浏览器登录。
3. 把界面显示的公网 MCP 地址填入 Gemini 自定义应用。发起连接后，在桌面端核对授权码并确认。手动注册客户端时，可在「OAuth 凭据」创建静态 Client ID 和 Secret。

## 工作目录与权限

| 权限档位 | 文件操作 |
| --- | --- |
| 只读（GPT Chat 默认） | 读取和搜索授权文件，关闭写入与命令执行。 |
| 全审批 | 读取、创建和修改均需桌面确认。目录列表有单独开关。 |
| 自动读 · 写审批（默认） | 可读取和搜索授权文件。创建和修改需确认。 |
| 直接读写 | 可直接修改符合条件的文本文件，保留带冲突检查的撤销记录。 |

切换授权目录会清空对应通道的旧审批和撤销记录，并请求取消该通道的在途任务。其他通道可继续工作。授权目录与连接偏好保存在应用数据目录的 `webridge.json`。配置 schema_version 2 使用唯一的四通道 `channels` 表；旧版设置读取时转换，在下一次成功保存时写入新版。配置损坏或版本不受支持时明确报错，不自动覆盖原文件。

启用命令行后，PowerShell 默认仍需桌面审批。后端仅在命令行开启且当前档位为「直接读写」时接受免审批配置。预设命令由本机用户配置。两类进程均使用当前 Windows 用户权限。 [安全策略](SECURITY.md)

## 内置 Tailscale Funnel

默认节点名称是 `webridge`。首次启动选择「打开浏览器登录 Tailscale」，将这个独立节点加入你的 Tailnet。窗口会显示实际分配的 `.ts.net` 地址。Tailnet 需启用 MagicDNS、HTTPS，以及适用于该节点的 `funnel` 策略属性。内置模式不依赖系统 Tailscale 客户端或后台服务。

可选的 Auth Key 只用于当前启动，通过辅助进程环境变量传递。后续启动从 `%LOCALAPPDATA%\com.webridge.desktop\tsnet-state` 恢复节点身份。换号时用「重置 Tailscale 登录」，完成后重新登录。旧节点的 Tailnet 后台记录可在 Tailscale 管理界面移除。保留现有节点或旧域名时，可改选「系统 Tailscale」。

## Google Studio 与 DeepSeek Web 本机直连

1. 在对应页签选择工作目录并点击「启动桥接」。固定端口被占用时可更换端口，留空可自动分配。
2. 点击「复制扩展连接地址」，把地址填入支持 Streamable HTTP 的浏览器 MCP 扩展设置。使用自定义请求头的客户端可以在「诊断」复制对应通道的 Bearer 口令。
3. 扩展遇到 Origin 校验时，在对应通道「设置」填写浏览器显示的完整扩展 Origin。保存后，正在运行的对应通道会重启。先用只读工具验证工作目录。

两个直连通道各自使用保存在 Windows 凭据管理器的回环口令。带口令的连接地址应只填入扩展设置。

## 权限与任务生命周期

权限降级（包括切换至只读、全部审批，或直接读写降至自动读取）取消该通道旧执行、撤销旧审批；升级权限不自动执行待审批请求。关闭 Shell 取消同步及异步 PowerShell，不影响独立白名单预设；关闭自动批准取消已经取得执行授权的 Shell，尚未批准的请求保持待审批。更新预设列表取消旧预设执行。撤销 Web OAuth 客户端时取消该身份的执行、撤销审批并移除会话，不影响其他客户端。取消为协作式进程回收，不回滚此前已完成的文件操作，也不能撤回已发送响应。工作区切换仍取消旧工作区任务并清除审批；新的授权不复活旧执行。

## 连接诊断

通道主状态显示监听或隧道是否就绪，并区分是否已观察到有效 MCP 请求。诊断窗口按本地监听、传输、认证客户端、MCP 会话和工具响应分层显示，记录最近通信时间及失败次数。历史会话和此前成功通信不代表平台仍在线；工具响应无 MCP 错误不等于后台任务已完成。GPT 控制面指标复用既有探测，与 MCP HTTP 错误分别显示。统计属于本次通道运行，不保存请求内容或令牌。

## 异步工程任务

短命令可用 `run_preset` 或 `run_powershell`。长时间任务使用以下工具：

| 工具 | 功能 |
| --- | --- |
| `start_preset_task` | 启动本机用户配置的白名单预设；每次执行指定唯一 request_key |
| `start_powershell_task` | 启动异步 PowerShell；受 Shell 开关、权限与审批限制 |
| `list_preset_tasks` / `get_preset_task` | 查询当前认证身份与工作区内的任务 |
| `read_preset_output` | 读取 stdout/stderr，按 next_offset 增量续读；可用 base64 保留原始字节 |
| `cancel_preset_task` | 请求取消；继续查询直到终态 |

预设任务默认超时 600 s，最大 86400 s；重试同一任务时必须使用相同 request_key、预设名称及超时。异步 PowerShell 参数为 command、可选 cwd（工作区相对子目录）、request_key、可选 timeout_sec（5–86400 s，默认 600）。仅在启用 Shell、直接读写且开启自动批准时直接执行，否则需要桌面明确审批；批量批准不会执行 Shell。待审批重试不会转为自动批准。重复 key 必须对应同一命令、目录及超时。已拒绝或中断的任务不会自动重跑。单通道同时仅容许一个持久化异步任务（包括待审批）；同步 Shell 与异步 Shell 共用原有两个执行槽。

任务记录和输出归档保存在用户 WeBridge AppData 下各通道的 `*.sessions.json.tasks` 类目录（实际名称取决于会话文件）。每通道最多保留 32 条记录，保留期 7 天；每流最多保存前 4 MiB，并保留近期内存尾部。读取时检查 lost_bytes、archived_bytes、memory_retained_from、persisted_complete 及归档错误状态。完整大型工程日志应由程序自行保存到工作目录。超过记录保留范围的 request_key 不保证去重。归档仅保存必要元数据（包括命令指纹），不保存原始命令或认证令牌；输出可能包含敏感信息，不应共享归档目录。

MCP 网络断线不终止任务；同一认证身份和工作区可重连查询。停止桥接、切换工作区或退出程序会取消/回收执行。程序重新启动后可查询归档记录，未正常落盘终态的任务标记为 interrupted，不自动重跑；异常退出时未归档输出可能无法恢复。

## 打包工作区上下文

「打包上下文」可在启动桥接前或运行时使用。可选整个工作目录、指定相对子目录，或 Git 中已暂存、未暂存及未跟踪的现存文件。选择带行号的完整代码，或目录树与符号大纲。生成后可查看文件数、字符数和估算 Token 数，再复制或另存为 Markdown。「复制工作区速览」提供目录名、识别出的技术栈和预设名称，可附在扩展生成的 System Instructions 后。

打包会跳过隐藏路径、依赖和构建目录、Secret Guard 命中的路径、识别到的私钥内容、非 UTF-8 文本及超过单文件上限的文件。界面会显示达到打包预算的提示。Token 数为估算值，上传前请核对项目代码的数据使用要求。

## 构建和检查

开发机需安装 Node.js 24、Rust MSVC、Visual Studio C++ Build Tools、Python 3、Go 1.27.4 或兼容版本及 .NET Framework 4.x C# 编译器。

```powershell
npm ci
npm run build:exe
```

便携包生成在仓库上一级的 `Portable/WeBridge.exe`。以普通用户执行 `--verify` 可检查实际解包资源。Tauri 的 NSIS 安装包使用 `tauri build --bundles nsis` 构建。仅执行 `npm run build` 会生成生产前端 `dist/`；桌面开发模式可运行 `npm run dev:app` 或 `start-webridge.cmd`。

应用构建版本取自 `package.json`，并与 npm 锁文件、`Cargo.toml` / `Cargo.lock`、`tauri.conf.json`、运行时清单的产品版本及当前变更日志对齐。正式程序使用 Rust 实现 MCP 网关，发布包仅包含两个隧道客户端、Toolbox 及许可文件。Python 仅用于开发打包和相关测试。

开发检查

```powershell
node scripts/public-release/verify-versions.mjs
npm test
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --locked -- --test-threads=1
```

如果是全新检出且缺少 Rust 构建所需资源，可先执行 `node scripts/prepare-lb018-resources.mjs --portable-resources-only`。

## GPT Chat Tunnel

首次接入步骤见 [README 的 ChatGPT 教程](README.md#chatgpt-接入)。Tunnel ID 与 Runtime API Key 分别用于 Tunnel 标识和运行时认证。使用向导保存凭据，密钥存放在 Windows 安全凭据中。隧道就绪不代表 ChatGPT 会话已可调用工具；先调用 workspace_context，再使用 filesystem 的 list 操作（需开启目录列表）。HTTP 404 会话过期时重新连接现有插件并刷新工具列表，然后从新对话复测。

## 常见问题

- Gemini 账号没有自定义应用入口：先检查 Google 账号资格，桥接工具不能为账号开启该功能。AI Studio 扩展方式独立于此。
- Tailscale 登录成功但没有公网地址：检查 Tailnet 的 MagicDNS、HTTPS 与 Funnel 策略，打开软件诊断查看原因。
- Google Studio 或 DeepSeek Web 无法连接时，核对回环端口、扩展 Origin 和认证地址；不要把公网 OAuth 地址填入本机扩展配置。
- 长任务断线：重连后用同一身份查询任务；不要直接重复启动。应用退出后不会自动恢复任务。
- 端口被占用：在设置中更换对应通道的回环端口或留空自动分配。
