use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
use std::os::windows::io::OwnedHandle;

use crate::credentials::{CredentialStore, SecretString, WindowsCredentialStore};
use crate::security::random_prefixed_id;

const READINESS_TIMEOUT: Duration = Duration::from_secs(25);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const LIVENESS_INTERVAL: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_secs(5);
const RESTART_DELAYS: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(8), Duration::from_secs(30)];
const RATE_LIMIT_RESTART_MIN: Duration = Duration::from_secs(60);
const STABLE_READY_RESET: Duration = Duration::from_secs(60);
const MAX_OUTPUT_LINE: usize = 8192;
const METRICS_LIMIT: u64 = 1024 * 1024;
const STARTUP_HEALTH_INTERVAL: Duration = Duration::from_secs(1);
const POLL_FRESHNESS_SECONDS: f64 = 90.0;
const CONTROL_PLANE_BASE_URL: &str = "https://api.openai.com";
const CONTROL_PLANE_API_KEY_ENV: &str = "CONTROL_PLANE_API_KEY";
const CONTROL_PLANE_TUNNEL_ID_ENV: &str = "CONTROL_PLANE_TUNNEL_ID";
const MCP_EXTRA_HEADERS_ENV: &str = "MCP_EXTRA_HEADERS";
const HEALTH_LISTEN_ADDR_ENV: &str = "HEALTH_LISTEN_ADDR";
const HEALTH_URL_FILE_ENV: &str = "HEALTH_URL_FILE";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GptTunnelStatus {
    pub(crate) control_plane: ControlPlaneEvidence,
    pub(crate) phase: &'static str,
    pub(crate) detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ControlPlaneEvidence {
    pub(crate) checked_ms: Option<u64>,
    pub(crate) local_ready: bool,
    pub(crate) metrics_available: bool,
    pub(crate) last_poll_success_ms: Option<u64>,
    pub(crate) poll_successes: u64,
    pub(crate) poll_errors: u64,
    pub(crate) current_http_error: Option<u16>,
    pub(crate) recent_poll_healthy: bool,
}

struct StopSignal {
    stopped: Mutex<bool>,
    changed: Condvar,
}

impl StopSignal {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            changed: Condvar::new(),
        }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.lock().map(|guard| *guard).unwrap_or(true)
    }

    fn trigger(&self) {
        if let Ok(mut guard) = self.stopped.lock() {
            *guard = true;
        }
        self.changed.notify_all();
    }

    fn wait_timeout(&self, duration: Duration) -> bool {
        let Ok(guard) = self.stopped.lock() else {
            return true;
        };
        if *guard {
            return true;
        }
        let Ok((guard, _)) = self
            .changed
            .wait_timeout_while(guard, duration, |stopped| !*stopped)
        else {
            return true;
        };
        *guard
    }
}

struct TunnelProcess {
    child: Child,
    #[cfg(windows)]
    job: Option<OwnedHandle>,
    url_file: PathBuf,
}

impl Drop for TunnelProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        #[cfg(windows)]
        {
            self.job.take();
        }
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.url_file);
    }
}

#[derive(Default)]
struct ProcessDiagnostics {
    last_code: Option<u16>,
    last_code_at: f64,
}

struct SharedTunnelState {
    status: GptTunnelStatus,
}

pub(crate) struct GptTunnelHandle {
    state: Arc<Mutex<SharedTunnelState>>,
    stop: Arc<StopSignal>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct LaunchConfig {
    executable: PathBuf,
    tunnel_id: String,
    runtime_key: SecretString,
    bearer_token: String,
    port: u16,
}

struct ChildRun {
    process: TunnelProcess,
    readers: Vec<JoinHandle<()>>,
    diagnostics: Arc<Mutex<ProcessDiagnostics>>,
}

impl Drop for ChildRun {
    fn drop(&mut self) {
        // Kill the entire job before joining pipe readers. Drop also removes the
        // generation-specific health URL file.
        let _ = self.process.child.kill();
        #[cfg(windows)]
        { self.process.job.take(); }
        let _ = self.process.child.wait();
        for reader in self.readers.drain(..) { let _ = reader.join(); }
    }
}

impl GptTunnelHandle {
    pub(crate) fn start(
        tunnel_id: Option<&str>,
        port: u16,
        bearer_token: &str,
        on_log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        let stop = Arc::new(StopSignal::new());
        let Some(tunnel_id) = tunnel_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return Self::fault_handle(stop, "尚未配置 OpenAI Tunnel ID，请在接入向导或设置中填写并保存。".into(), &on_log);
        };
        let runtime_key = match WindowsCredentialStore::default().read_runtime_api_key() {
            Ok(Some(secret)) if !secret.expose_secret().trim().is_empty() => secret,
            Ok(_) => return Self::fault_handle(stop, "未找到已保存的 Runtime API Key，请在接入向导或设置中填写并保存。".into(), &on_log),
            Err(_) => return Self::fault_handle(stop, "无法读取 Windows 安全凭据中的 Runtime API Key。".into(), &on_log),
        };
        let Some(executable) = resolve_tunnel_client_exe() else {
            return Self::fault_handle(stop, "未找到内置 OpenAI tunnel-client.exe，请检查 runtime/tunnel-client 目录。".into(), &on_log);
        };
        let config = LaunchConfig { executable, tunnel_id: tunnel_id.to_owned(), runtime_key, bearer_token: bearer_token.to_owned(), port };
        let state = Arc::new(Mutex::new(SharedTunnelState {
            status: GptTunnelStatus { control_plane: Default::default(), phase: "starting", detail: Some("正在启动 OpenAI Tunnel…".into()) },
        }));
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        let worker_log = Arc::clone(&on_log);
        let worker = match thread::Builder::new().name("gwb-openai-tunnel".into())
            .spawn(move || supervise(config, worker_state, worker_stop, worker_log)) {
            Ok(worker) => Some(worker),
            Err(_) => {
                publish(&state, &stop, "fault", Some("无法启动 OpenAI Tunnel 后台任务".into()), &on_log);
                None
            }
        };
        Self { state, stop, worker: Mutex::new(worker) }
    }

    fn fault_handle(stop: Arc<StopSignal>, detail: String, on_log: &Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        on_log(&detail);
        Self {
            state: Arc::new(Mutex::new(SharedTunnelState { status: GptTunnelStatus { control_plane: Default::default(), phase: "fault", detail: Some(detail) } })),
            stop,
            worker: Mutex::new(None),
        }
    }

    pub(crate) fn snapshot(&self) -> GptTunnelStatus {
        self.state.lock().map(|guard| guard.status.clone()).unwrap_or_else(|_| GptTunnelStatus {
            control_plane: Default::default(),
            phase: "fault", detail: Some("无法读取 OpenAI Tunnel 状态锁".into()),
        })
    }

    pub(crate) fn stop_now(&self) {
        self.stop.trigger();
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(worker) = worker.take() { let _ = worker.join(); }
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.status = GptTunnelStatus { control_plane: Default::default(), phase: "stopped", detail: None };
        }
    }
}

impl Drop for GptTunnelHandle {
    fn drop(&mut self) { self.stop_now(); }
}

fn publish(
    state: &Mutex<SharedTunnelState>, stop: &StopSignal, phase: &'static str,
    detail: Option<String>, on_log: &Arc<dyn Fn(&str) + Send + Sync>,
) {
    let message = detail.clone().unwrap_or_else(|| "OpenAI Tunnel 已就绪".into());
    let changed = if let Ok(mut guard) = state.lock() {
        if stop.is_stopped() || (guard.status.phase==phase && guard.status.detail==detail) { false } else {
            guard.status.phase=phase;
            guard.status.detail=detail;
            true
        }
    } else { false };
    if changed && !stop.is_stopped() { on_log(&message); }
}

fn spawn_client(config: &LaunchConfig) -> Result<ChildRun, String> {
    let url_file = std::env::temp_dir().join(format!("{}.url", random_prefixed_id("webridge-gpt-tunnel-")));
    let mcp_url = format!("http://127.0.0.1:{}/mcp", config.port);
    let bearer_header = format!("Authorization: Bearer {}", config.bearer_token);
    let mut command = Command::new(&config.executable);
    command.arg("run")
        .args(["--control-plane.base-url", CONTROL_PLANE_BASE_URL])
        .args(["--mcp.server-url", &mcp_url])
        .env(CONTROL_PLANE_TUNNEL_ID_ENV, &config.tunnel_id)
        .env(CONTROL_PLANE_API_KEY_ENV, config.runtime_key.expose_secret().trim())
        .env(MCP_EXTRA_HEADERS_ENV, &bearer_header)
        .env(HEALTH_LISTEN_ADDR_ENV, "127.0.0.1:0")
        .env(HEALTH_URL_FILE_ENV, url_file.as_os_str())
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    spawn_configured_client(command, url_file)
}

fn spawn_configured_client(mut command: Command, url_file: PathBuf) -> Result<ChildRun, String> {
    #[cfg(windows)]
    let (mut child, job) = crate::runtime::spawn_in_kill_on_close_job(&mut command)
        .map_err(|e| format!("启动 OpenAI Tunnel 客户端失败：{e}"))?;
    #[cfg(not(windows))]
    let mut child = command.spawn().map_err(|e| format!("启动 OpenAI Tunnel 客户端失败：{e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut run = ChildRun {
        process: TunnelProcess { child, #[cfg(windows)] job: Some(job), url_file },
        readers: Vec::new(),
        diagnostics: Arc::new(Mutex::new(ProcessDiagnostics::default())),
    };
    // Do not forward raw client output: it can contain credentials or upstream
    // response data. Only extract the recognized control-plane status codes.
    if let Some(out) = stdout {
        let diagnostics = Arc::clone(&run.diagnostics);
        run.readers.push(thread::Builder::new().name("gwb-tunnel-stdout".into())
            .spawn(move || stream_child_output(out, diagnostics)).map_err(|_| "无法启动 Tunnel 输出读取线程")?);
    }
    if let Some(err) = stderr {
        let diagnostics = Arc::clone(&run.diagnostics);
        run.readers.push(thread::Builder::new().name("gwb-tunnel-stderr".into())
            .spawn(move || stream_child_output(err, diagnostics)).map_err(|_| "无法启动 Tunnel 输出读取线程")?);
    }
    Ok(run)
}

fn stream_child_output<R: Read>(reader: R, diagnostics: Arc<Mutex<ProcessDiagnostics>>) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        line.clear();
        match (&mut reader).take(MAX_OUTPUT_LINE as u64).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if line.ends_with(b"\n") {
                    if !oversized {
                        if let Ok(line) = std::str::from_utf8(&line) {
                            if let Some(code) = control_plane_status(line) {
                                if let Ok(mut status) = diagnostics.lock() { status.last_code = Some(code); status.last_code_at = epoch_seconds(); }
                            }
                        }
                    }
                    oversized = false;
                } else { oversized = true; }
            }
        }
    }
}

fn control_plane_status(line: &str) -> Option<u16> {
    if !line.contains("poll failed") || !line.contains("component=controlplane") { return None; }
    let (_, remainder) = line.split_once("unexpected status ")?;
    let code: String = remainder.chars().take_while(char::is_ascii_digit).take(4).collect();
    if code.len() != 3 { return None; }
    code.parse().ok()
}

fn configuration_error(code: Option<u16>) -> bool {
    matches!(code, Some(401 | 403 | 404))
}

fn restart_delay(attempt: usize, code: Option<u16>) -> Option<Duration> {
    if configuration_error(code) { return None; }
    RESTART_DELAYS.get(attempt).copied().map(|delay| {
        if code == Some(429) { delay.max(RATE_LIMIT_RESTART_MIN) } else { delay }
    })
}

fn epoch_seconds() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

#[derive(Clone, Copy, Debug, Default)]
struct PollMetrics {
    success_at: f64,
    errors: u64,
    successes: u64,
}

fn parse_poll_metrics(body: &str) -> Option<PollMetrics> {
    let mut success_at: Option<f64> = None;
    let mut errors = 0u64;
    let mut successes = 0u64;
    for line in body.lines().filter(|line| !line.starts_with('#')) {
        let Some((key, value)) = line.rsplit_once(' ') else { continue; };
        let name = key.split('{').next()?;
        let value = match value.trim().parse::<f64>() {
            Ok(value) if value.is_finite() && value >= 0.0 => value,
            _ => continue,
        };
        match name {
            "commands_poll_last_successful_timestamp_seconds" => {
                success_at = Some(success_at.unwrap_or(0.0).max(value));
            }
            "commands_poll_errors_total" => errors = errors.saturating_add(value as u64),
            "commands_poll_latency_seconds_count" if key.contains("error=\"false\"") => {
                successes = successes.saturating_add(value as u64);
            }
            _ => {}
        }
    }
    Some(PollMetrics { success_at: success_at?, errors, successes })
}

fn health_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_millis(750)))
        .build()
        .into()
}

fn probe_poll_metrics(agent: &ureq::Agent, base: &str) -> Option<PollMetrics> {
    let authority = base.trim().trim_end_matches('/').strip_prefix("http://")?;
    let addr = authority.parse::<SocketAddr>().ok()?;
    if !addr.ip().is_loopback() || addr.port() == 0 { return None; }
    let mut response = agent.get(&format!("http://{addr}/metrics")).call().ok()?;
    if response.status().as_u16() != 200 { return None; }
    let body = response.body_mut().with_config().limit(METRICS_LIMIT).read_to_string().ok()?;
    parse_poll_metrics(&body)
}

#[derive(Default)]
struct PollTracker {
    previous: Option<PollMetrics>,
    failed: bool,
}

impl PollTracker {
    fn observe(&mut self, metrics: PollMetrics, now: f64, diagnostics: &mut ProcessDiagnostics) -> bool {
        let previous = self.previous.unwrap_or_default();
        let new_success = metrics.successes > previous.successes || metrics.success_at > previous.success_at;
        let new_error = metrics.errors > previous.errors;
        // A recognized failure newer than the last successful poll remains
        // relevant even when /readyz stays green. Require fresh success to clear it.
        if new_success && metrics.success_at >= diagnostics.last_code_at.floor() && !new_error {
            diagnostics.last_code = None;
            diagnostics.last_code_at = 0.0;
            self.failed = false;
        }
        if new_error || diagnostics.last_code.is_some() { self.failed = true; }
        self.previous = Some(metrics);
        metrics.success_at > 0.0
            && now >= metrics.success_at - 5.0
            && now - metrics.success_at <= POLL_FRESHNESS_SECONDS
            && !self.failed
    }
}

fn supervise(config: LaunchConfig, state: Arc<Mutex<SharedTunnelState>>, stop: Arc<StopSignal>, on_log: Arc<dyn Fn(&str) + Send + Sync>) {
    supervise_with(|| spawn_client(&config), state, stop, on_log);
}

fn supervise_with(
    mut launch: impl FnMut() -> Result<ChildRun, String>,
    state: Arc<Mutex<SharedTunnelState>>,
    stop: Arc<StopSignal>,
    on_log: Arc<dyn Fn(&str) + Send + Sync>,
) {
    let mut attempts = 0;
    while !stop.is_stopped() {
        let mut run = match launch() {
            Ok(run) => run,
            Err(detail) => { publish(&state, &stop, "fault", Some(detail), &on_log); return; }
        };
        if let Ok(mut guard)=state.lock() {guard.status.control_plane=ControlPlaneEvidence::default();}
        let agent = health_agent();
        let mut tracker = PollTracker::default();
        let started = Instant::now();
        let mut ready_since: Option<Instant> = None;
        let mut ever_ready = false;
        let mut health_url = None;
        let exit_detail = loop {
            if stop.is_stopped() { return; }
            match run.process.child.try_wait() {
                Ok(Some(exit)) => break format!("OpenAI Tunnel 客户端已退出（{exit}）"),
                Ok(None) => {}
                Err(error) => {
                    // A query error is not proof of exit; do not start a second client.
                    ready_since = None;
                    publish(&state, &stop, "reconnecting", Some(format!("无法查询 Tunnel 进程状态：{error}")), &on_log);
                    if stop.wait_timeout(RETRY_INTERVAL) { return; }
                    continue;
                }
            }
            if health_url.is_none() {
                health_url = fs::read_to_string(&run.process.url_file).ok()
                    .map(|raw| raw.trim().to_owned()).filter(|url| !url.is_empty());
            }
            let local_ready = health_url.as_deref().is_some_and(probe_readyz);
            let metrics = if local_ready { health_url.as_deref().and_then(|base| probe_poll_metrics(&agent, base)) } else { None };
            let (healthy, code) = match run.diagnostics.lock() {
                Ok(mut diagnostics) => {
                    let healthy = metrics.is_some_and(|metrics| tracker.observe(metrics, epoch_seconds(), &mut diagnostics));
                    (healthy, diagnostics.last_code)
                }
                Err(_) => (false, None),
            };
            if let Ok(mut guard)=state.lock() {
                let poll=&mut guard.status.control_plane;
                poll.checked_ms=Some(super::oauth::now_unix_ms());
                poll.local_ready=local_ready;
                poll.metrics_available=metrics.is_some();
                poll.current_http_error=code;
                poll.recent_poll_healthy=healthy;
                if let Some(metrics)=metrics {
                    poll.last_poll_success_ms=(metrics.success_at>0.0).then_some((metrics.success_at*1000.0) as u64);
                    poll.poll_successes=metrics.successes;
                    poll.poll_errors=metrics.errors;
                }
            }
            if healthy {
                publish(&state, &stop, "ready", None, &on_log);
                ever_ready = true;
                let since = ready_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= STABLE_READY_RESET { attempts = 0; }
            } else {
                ready_since = None;
                if configuration_error(code) {
                    // The client is still alive. Report credentials/permissions,
                    // but let its own poll loop recover if the server changes.
                    publish(&state, &stop, "fault", code.map(control_plane_message), &on_log);
                } else if code == Some(429) {
                    publish(&state, &stop, "reconnecting", code.map(control_plane_message), &on_log);
                } else if ever_ready || started.elapsed() >= READINESS_TIMEOUT {
                    publish(&state, &stop, "reconnecting", Some(if local_ready { "本机 Tunnel 已就绪，尚未观测到近期成功的控制面轮询，等待客户端恢复。".into() } else { "OpenAI Tunnel 尚未就绪，保留客户端并等待其自行恢复。".into() }), &on_log);
                }
            }
            let interval = if health_url.is_none() && started.elapsed() < READINESS_TIMEOUT { POLL_INTERVAL } else if !ever_ready && started.elapsed() < READINESS_TIMEOUT && code.is_none() { STARTUP_HEALTH_INTERVAL } else { LIVENESS_INTERVAL };
            if stop.wait_timeout(interval) { return; }
        };
        // Ensure pipe readers finish before inspecting the final diagnostic.
        // Drop owns the child and joins both readers before another spawn.
        let diagnostics = Arc::clone(&run.diagnostics);
        drop(run);
        if let Ok(mut guard)=state.lock() {
            guard.status.control_plane.local_ready=false;
            guard.status.control_plane.metrics_available=false;
            guard.status.control_plane.recent_poll_healthy=false;
        }
        if stop.is_stopped() { return; }
        let code = diagnostics.lock().ok().and_then(|d| d.last_code);
        let Some(delay) = restart_delay(attempts, code) else {
            let detail = if configuration_error(code) { code.map(control_plane_message).unwrap_or(exit_detail) }
                else { format!("{exit_detail}；自动重启预算已用尽，请检查连接后手动重启。") };
            publish(&state, &stop, "fault", Some(detail), &on_log);
            return;
        };
        attempts += 1;
        let cause = if code == Some(429) { "；此前控制面返回 HTTP 429" } else { "" };
        publish(&state, &stop, "reconnecting", Some(format!("{exit_detail}{cause}；{} 秒后尝试重新启动（{}/{}）", delay.as_secs(), attempts, RESTART_DELAYS.len())), &on_log);
        if stop.wait_timeout(delay) { return; }
    }
}

#[cfg(test)]
fn control_plane_poll_diagnostic(line: &str) -> Option<String> {
    control_plane_status(line).map(control_plane_message)
}

fn control_plane_message(code: u16) -> String {
    let hint = match code {
        401 => "请在 GPT Chat 接入向导核对并重新保存该 Tunnel 的 Runtime API Key。",
        403 => "请核对 Tunnel 所属组织，以及该密钥主体的 Tunnels Read + Use 权限。",
        404 => "请核对 Tunnel ID、所属组织和工作区关联，以及该 Tunnel 是否仍存在。",
        429 => "请求受限，客户端正在退避重试。",
        _ => "客户端正在退避重试，请查看 Tunnel 状态。",
    };
    format!("OpenAI Tunnel 控制面轮询失败（HTTP {code}）。{hint}")
}

fn resolve_tunnel_client_exe() -> Option<PathBuf> {
    super::runtime_paths::resolve_sidecar("runtime/tunnel-client/tunnel-client.exe")
}

fn ready_status_line(line: &[u8]) -> bool {
    let Ok(line) = std::str::from_utf8(line) else { return false; };
    let Some(line) = line.strip_suffix("\r\n") else { return false; };
    let mut parts = line.splitn(3, ' ');
    matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1"))
        && parts.next() == Some("200")
        && parts.next().is_some()
}

fn probe_readyz(health_base_url: &str) -> bool {
    let trimmed = health_base_url.trim().trim_end_matches('/');
    let Some(authority) = trimmed.strip_prefix("http://") else { return false; };
    let Ok(addr) = authority.parse::<SocketAddr>() else { return false; };
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() || stream.set_write_timeout(Some(remaining)).is_err() {
        return false;
    }
    let req = format!("GET /readyz HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    if Write::write_all(&mut stream, req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 256];
    let mut used = 0;
    while used < buf.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || stream.set_read_timeout(Some(remaining)).is_err() {
            return false;
        }
        match stream.read(&mut buf[used..]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => used += n,
        }
        if let Some(end) = buf[..used].windows(2).position(|pair| pair == b"\r\n") {
            return ready_status_line(&buf[..end + 2]);
        }
    }
    false
}

#[cfg(test)]
mod diagnostics_tests {
    use super::{control_plane_poll_diagnostic, probe_readyz, ready_status_line};

    use super::{PollMetrics, PollTracker, ProcessDiagnostics, StopSignal, RESTART_DELAYS, RATE_LIMIT_RESTART_MIN, parse_poll_metrics, restart_delay};
    use std::time::Duration;

    #[test]
    fn remote_poll_evidence_is_required_and_fresh_success_recovers() {
        let parse = |time: f64, errors: u64, successes: u64| parse_poll_metrics(&format!(
            "# HELP commands_poll_errors_total errors\ncommands_poll_errors_total{{error_kind=\"other\"}} {errors}\ncommands_poll_last_successful_timestamp_seconds{{otel_scope_name=\"controlplane\"}} {time}\ncommands_poll_latency_seconds_count{{error=\"false\"}} {successes}\ncommands_poll_latency_seconds_count{{error=\"true\"}} {errors}\n"
        )).unwrap();
        let mut tracker = PollTracker::default();
        let mut diagnostic = ProcessDiagnostics { last_code: Some(429), last_code_at: 100.0 };
        assert!(!tracker.observe(parse(0.0, 2, 0), 101.0, &mut diagnostic));
        assert_eq!(diagnostic.last_code, Some(429));
        assert!(tracker.observe(parse(103.0, 2, 1), 104.0, &mut diagnostic));
        assert!(diagnostic.last_code.is_none());
        assert!(tracker.observe(parse(103.0, 2, 1), 133.0, &mut diagnostic));
        diagnostic.last_code = Some(401);
        diagnostic.last_code_at = 134.0;
        assert!(!tracker.observe(parse(103.0, 3, 1), 135.0, &mut diagnostic));
        assert!(!tracker.observe(parse(103.0, 3, 1), 140.0, &mut diagnostic));
        assert!(tracker.observe(parse(141.0, 3, 2), 142.0, &mut diagnostic));
        assert!(!tracker.observe(parse(141.0, 3, 2), 232.0, &mut diagnostic));
        assert!(parse_poll_metrics("unrelated_metric 1").is_none());
        assert!(parse_poll_metrics("commands_poll_last_successful_timestamp_seconds NaN").is_none());
        let mut fresh = PollTracker::default();
        assert!(fresh.observe(PollMetrics {success_at: 300.0, errors: 0, successes: 1}, 301.0, &mut ProcessDiagnostics::default()));
    }

    #[test]
    fn restart_budget_differentiates_rate_limit_and_configuration_errors() {
        for (i, delay) in RESTART_DELAYS.into_iter().enumerate() {
            assert_eq!(restart_delay(i, None), Some(delay));
            assert_eq!(restart_delay(i, Some(429)), Some(RATE_LIMIT_RESTART_MIN));
        }
        for code in [401, 403, 404] { assert_eq!(restart_delay(0, Some(code)), None); }
        assert_eq!(restart_delay(RESTART_DELAYS.len(), None), None);
        assert_eq!(restart_delay(RESTART_DELAYS.len(), Some(429)), None);
    }

    #[test]
    fn stop_interrupts_restart_backoff() {
        use std::{sync::Arc, thread, time::Instant};
        let stop = Arc::new(StopSignal::new());
        let worker_stop = Arc::clone(&stop);
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || { tx.send(()).unwrap(); worker_stop.wait_timeout(RATE_LIMIT_RESTART_MIN) });
        rx.recv().unwrap();
        let started = Instant::now();
        stop.trigger();
        assert!(worker.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[cfg(windows)]
    #[test]
    fn supervisor_restarts_exited_child_but_stop_cancels_pending_restart() {
        use super::{SharedTunnelState, GptTunnelStatus, spawn_configured_client, supervise_with};
        use std::{sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}}, process::{Command, Stdio}, thread, time::Instant};
        let state = Arc::new(Mutex::new(SharedTunnelState { status: GptTunnelStatus { control_plane: Default::default(), phase: "starting", detail: None } }));
        let stop = Arc::new(StopSignal::new());
        let launches = Arc::new(AtomicUsize::new(0));
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        let worker_launches = Arc::clone(&launches);
        let worker = thread::spawn(move || {
            supervise_with(|| {
                worker_launches.fetch_add(1, Ordering::AcqRel);
                let mut command = Command::new("cmd.exe");
                command.args(["/d", "/c", "exit", "7"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                let url_file = std::env::temp_dir().join(crate::security::random_prefixed_id("test-tunnel-health-"));
                spawn_configured_client(command, url_file)
            }, worker_state, worker_stop, Arc::new(|_| {}));
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let count = launches.load(Ordering::Acquire);
            let detail = state.lock().unwrap().status.detail.clone().unwrap_or_default();
            if count == 2 && detail.contains("2/3") { break; }
            if Instant::now() >= deadline {
                stop.trigger(); worker.join().unwrap(); panic!("second restart not scheduled: {count}, {detail}");
            }
            thread::sleep(Duration::from_millis(20));
        }
        let start = Instant::now();
        stop.trigger();
        worker.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(launches.load(Ordering::Acquire), 2);
    }

    // Explicit integration test: uses the bundled executable but only a synthetic
    // loopback control plane, with an isolated profile and dummy credential.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires bundled tunnel-client.exe; run explicitly for release validation"]
    fn bundled_client_recovers_from_rate_limit_without_process_restart() {
        use super::{GptTunnelStatus, SharedTunnelState, spawn_configured_client, supervise_with};
        use std::{fs, io::Write, net::TcpListener, process::{Command, Stdio}, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}}, thread, time::Instant};
        // This integration fixture intentionally resolves from the source tree;
        // Cargo may put test executables inside profile/build/<hash>/out.
        let executable=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("runtime/tunnel-client/tunnel-client.exe");
        assert!(executable.is_file(),"bundled tunnel-client fixture is missing");
        let temp = std::env::temp_dir().join(crate::security::random_prefixed_id("webridge-supervisor-test-"));
        fs::create_dir(&temp).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let control_plane = format!("http://{}", listener.local_addr().unwrap());
        let server_stop = Arc::new(AtomicBool::new(false));
        let allow = Arc::new(AtomicBool::new(false));
        let server_flag = Arc::clone(&server_stop);
        let server_allow = Arc::clone(&allow);
        let server = thread::spawn(move || {
            while !server_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                        if let Ok(request) = crate::http_request::read_request(&mut stream) {
                            let poll = request.path.split('?').next().is_some_and(|path| path.ends_with("/poll"));
                            let (status, body) = if poll && server_allow.load(Ordering::Acquire) {
                                thread::sleep(Duration::from_millis(50));
                                ("200 OK", r#"{"commands":[]}"#)
                            } else {
                                ("429 Too Many Requests", r#"{"error":{"message":"synthetic rate limit"}}"#)
                            };
                            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nRetry-After: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
                    Err(_) => break,
                }
            }
        });
        let state = Arc::new(Mutex::new(SharedTunnelState { status: GptTunnelStatus { control_plane: Default::default(), phase: "starting", detail: None } }));
        let stop = Arc::new(StopSignal::new());
        let launches = Arc::new(AtomicUsize::new(0));
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        let worker_launches = Arc::clone(&launches);
        let worker_temp = temp.clone();
        let worker = thread::spawn(move || {
            supervise_with(|| {
                worker_launches.fetch_add(1, Ordering::AcqRel);
                let url_file = worker_temp.join(crate::security::random_prefixed_id("health-"));
                let mut command = Command::new(&executable);
                command.env_clear();
                for key in ["SystemRoot", "WINDIR", "PATH", "TEMP", "TMP", "COMSPEC"] {
                    if let Some(value) = std::env::var_os(key) { command.env(key, value); }
                }
                for key in ["USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME"] {
                    command.env(key, &worker_temp);
                }
                command.current_dir(&worker_temp)
                    .env(super::CONTROL_PLANE_API_KEY_ENV, "synthetic-local-key")
                    .args(["run", "--embedded-mcp-stub", "--control-plane.base-url", &control_plane,
                        "--control-plane.tunnel-id", "tunnel_0123456789abcdef0123456789abcdef",
                        "--health.listen-addr", "127.0.0.1:0", "--health.url-file"])
                    .arg(&url_file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                spawn_configured_client(command, url_file)
            }, worker_state, worker_stop, Arc::new(|_| {}));
        });
        let await_phase = |expected: &str, detail: Option<&str>| {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let status = state.lock().unwrap().status.clone();
                if status.phase == expected && detail.is_none_or(|needle| status.detail.as_deref().is_some_and(|text| text.contains(needle))) { return true; }
                if Instant::now() >= deadline { eprintln!("expected {expected}, actual {status:?}"); return false; }
                thread::sleep(Duration::from_millis(50));
            }
        };
        let limited = await_phase("reconnecting", Some("429"));
        let limited_evidence = state.lock().unwrap().status.control_plane.clone();
        allow.store(true, Ordering::Release);
        let recovered = await_phase("ready", None);
        let recovered_evidence = state.lock().unwrap().status.control_plane.clone();
        let count = launches.load(Ordering::Acquire);
        stop.trigger();
        worker.join().unwrap();
        server_stop.store(true, Ordering::Release);
        server.join().unwrap();
        let _ = fs::remove_dir_all(&temp);
        assert!(limited, "429 was not projected as reconnecting");
        assert!(recovered, "successful control-plane polling did not recover");
        assert_eq!(count, 1, "the client process should not restart on 429");
        assert_eq!(limited_evidence.current_http_error,Some(429));
        assert!(!limited_evidence.recent_poll_healthy);
        assert!(recovered_evidence.metrics_available);
        assert!(recovered_evidence.recent_poll_healthy);
        assert_eq!(recovered_evidence.current_http_error,None);
        assert!(recovered_evidence.last_poll_success_ms.is_some());
        assert!(recovered_evidence.poll_successes>0);
        println!("E4_CONTROL_PLANE limited={limited_evidence:?} recovered={recovered_evidence:?} launches={count}");
    }

    #[test]
    fn readiness_requires_complete_exact_http_status() {
        assert!(ready_status_line(b"HTTP/1.1 200 OK\r\n"));
        assert!(ready_status_line(b"HTTP/1.0 200 OK\r\n"));
        for line in [b"HTTP/1.1 2000 OK\r\n".as_slice(), b"HTTP/1.1 200", b"HTTP/1.1 503 Service Unavailable\r\n", b"HTTP/2 200 OK\r\n"] {
            assert!(!ready_status_line(line));
        }
        assert!(!probe_readyz("http://192.0.2.1:80"));
        assert!(!probe_readyz("https://127.0.0.1:1234"));
    }

    #[test]
    fn readiness_accepts_fragmented_status_line() {
        use std::{io::{Read, Write}, net::TcpListener, thread, time::Duration};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut request = [0; 256];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream.write_all(b"HTTP/1.1 2").unwrap();
            thread::sleep(Duration::from_millis(20));
            stream.write_all(b"00 OK\r\n\r\n").unwrap();
        });
        assert!(probe_readyz(&url));
        server.join().unwrap();
    }

    #[test]
    fn preserves_control_plane_http_code_beyond_the_log_limit() {
        let prefix = format!(
            "WARN poll failed; backing off {} component=controlplane",
            "x".repeat(280)
        );
        for code in ["401", "403", "404", "429"] {
            let line = format!(
                "{prefix} error=\"controlplane client: unexpected status {code}: response payload\""
            );
            let diagnostic = control_plane_poll_diagnostic(&line).unwrap();
            assert!(diagnostic.contains(&format!("HTTP {code}")));
            assert!(!diagnostic.contains("response payload"));
        }
        assert!(control_plane_poll_diagnostic(&format!("{prefix} unexpected status 40")).is_none());
        assert!(control_plane_poll_diagnostic("upstream MCP request: unexpected status 401").is_none());
    }
}
