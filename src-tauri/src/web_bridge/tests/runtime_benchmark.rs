//! Opt-in, release-mode local benchmark. Does not access the production app data,
//! credential store, autostart registry, or external tunnel control planes.
use super::*;
use std::{collections::BTreeMap, hint::black_box, time::Instant};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        Threading::{GetCurrentProcess, GetProcessHandleCount, GetProcessTimes},
    },
};

// This allocator exists only in the unit-test executable built with the opt-in
// runtime-bench feature. It counts requested live Rust bytes, not OS heap
// commit, external libraries, thread stacks or fragmentation.
#[cfg(feature = "runtime-bench")]
mod allocations {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
    };
    struct Counting;
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    #[global_allocator]
    static ALLOCATOR: Counting = Counting;
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                LIVE.fetch_add(layout.size(), Relaxed);
                COUNT.fetch_add(1, Relaxed);
            }
            ptr
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                LIVE.fetch_add(layout.size(), Relaxed);
                COUNT.fetch_add(1, Relaxed);
            }
            ptr
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size(), Relaxed);
            COUNT.fetch_sub(1, Relaxed);
            unsafe { System.dealloc(ptr, layout) };
        }
        unsafe fn realloc(&self, ptr: *mut u8, old: Layout, size: usize) -> *mut u8 {
            let new = unsafe { System.realloc(ptr, old, size) };
            if !new.is_null() {
                if size >= old.size() {
                    LIVE.fetch_add(size - old.size(), Relaxed);
                } else {
                    LIVE.fetch_sub(old.size() - size, Relaxed);
                }
            }
            new
        }
    }
    pub(super) fn live() -> (usize, usize) {
        (LIVE.load(Relaxed), COUNT.load(Relaxed))
    }
}

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "psapi")]
unsafe extern "system" {
    fn GetProcessMemoryInfo(
        process: HANDLE,
        counters: *mut ProcessMemoryCountersEx,
        size: u32,
    ) -> i32;
}

struct ProcessSample {
    cpu_ms: f64,
    private_bytes: usize,
    working_bytes: usize,
    threads: u32,
    handles: u32,
}

fn process_sample() -> ProcessSample {
    unsafe {
        let process = GetCurrentProcess();
        let mut mem = ProcessMemoryCountersEx::default();
        mem.cb = std::mem::size_of::<ProcessMemoryCountersEx>() as u32;
        assert_ne!(GetProcessMemoryInfo(process, &mut mem, mem.cb), 0);
        let mut created: FILETIME = std::mem::zeroed();
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        assert_ne!(
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user),
            0
        );
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let mut handles = 0;
        assert_ne!(GetProcessHandleCount(process, &mut handles), 0);
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut threads = 0;
        let mut ok = Thread32First(snapshot, &mut entry);
        while ok != 0 {
            if entry.th32OwnerProcessID == std::process::id() {
                threads += 1;
            }
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            ok = Thread32Next(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        ProcessSample {
            cpu_ms: (ticks(kernel) + ticks(user)) as f64 / 10_000.0,
            private_bytes: mem.private_usage,
            working_bytes: mem.working_set_size,
            threads,
            handles,
        }
    }
}

fn phase_summary(
    name: &str,
    start: &ProcessSample,
    samples: &[ProcessSample],
    seconds: f64,
) -> Value {
    let end = samples.last().unwrap();
    let mean = |field: fn(&ProcessSample) -> usize| {
        samples.iter().map(field).sum::<usize>() as f64 / samples.len() as f64
    };
    json!({
        "phase":name, "wall_s":seconds, "cpu_ms":end.cpu_ms-start.cpu_ms,
        "cpu_one_core_pct":(end.cpu_ms-start.cpu_ms)/seconds/10.0,
        "private_mean_mib":mean(|s|s.private_bytes)/1048576.0,
        "private_max_sample_mib":samples.iter().map(|s|s.private_bytes).max().unwrap() as f64/1048576.0,
        "working_mean_mib":mean(|s|s.working_bytes)/1048576.0,
        "threads_end":end.threads, "threads_max_sample":samples.iter().map(|s|s.threads).max().unwrap(),
        "handles_end":end.handles, "samples":samples.len(),
    })
}

fn idle_phase(name: &str) -> Value {
    let before = process_sample();
    let start = Instant::now();
    let mut samples = Vec::new();
    for _ in 0..5 {
        thread::sleep(Duration::from_secs(1));
        samples.push(process_sample());
    }
    phase_summary(name, &before, &samples, start.elapsed().as_secs_f64())
}

struct Client {
    port: u16,
    id: BridgeChannel,
    token: String,
    session: String,
}

impl Client {
    fn post(&self, method: &str, params: Value) -> (String, Value) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let host = if self.id == BridgeChannel::Web {
            "demo.trycloudflare.com".into()
        } else {
            format!("127.0.0.1:{}", self.port)
        };
        let path = if self.id == BridgeChannel::DeepSeek {
            "/deepseek/mcp"
        } else {
            "/mcp"
        };
        let session = if self.session.is_empty() {
            String::new()
        } else {
            format!("Mcp-Session-Id: {}\r\n", self.session)
        };
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        write!(stream,"POST {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n{session}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",self.token,body.len()).unwrap();
        let mut wire = String::new();
        stream.read_to_string(&mut wire).unwrap();
        let (head, body) = wire.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        (head.to_owned(), serde_json::from_str(body).unwrap())
    }
    fn read(&self) {
        let (_, response) = self.post(
            "tools/call",
            json!({"name":"read_files","arguments":{"paths":["sample.txt"]}}),
        );
        assert_eq!(response["result"]["isError"], false, "{response}");
        assert!(response.to_string().contains("benchmark-fixture"));
    }
}

fn percentile(values: &mut [f64], fraction: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * fraction).ceil() as usize]
}

fn start_fixture(
    root: &Path,
    channels: &mut Channels,
    saved: &mut SavedWebBridgeConfig,
    warmups: usize,
) -> Vec<Client> {
    let mut clients = Vec::new();
    for id in BridgeChannel::ALL {
        let folder = root.join(format!("{id:?}"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("sample.txt"), "benchmark-fixture\n".repeat(128)).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut gateway = Gateway::new(
            FilesystemService::active_workspace(&folder).unwrap(),
            PermissionLevel::AutoRead,
            true,
        );
        gateway.set_workspace_root(folder.clone());
        let token = format!("c6-synthetic-{id:?}");
        let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
        let (endpoint, token) = match id {
            BridgeChannel::Web => {
                let auth = Arc::new(BuiltinOAuth::new());
                let token = mint_test_token(
                    &Mutex::new(Gateway::new(
                        FilesystemService::active_workspace(&folder).unwrap(),
                        PermissionLevel::AutoRead,
                        true,
                    )),
                    &auth,
                    "https://demo.trycloudflare.com",
                );
                (
                    Endpoint::Web {
                        auth: Box::new(Arc::try_unwrap(auth).ok().unwrap()),
                        tunnel: TunnelHandle::ready_for_test("https://demo.trycloudflare.com"),
                    },
                    token,
                )
            }
            BridgeChannel::Local => (
                Endpoint::Local {
                    access: loopback::Access::for_test(&token, origin),
                    tunnel: None,
                },
                token,
            ),
            BridgeChannel::DeepSeek => (
                Endpoint::Local {
                    access: loopback::Access::for_deepseek_test(&token),
                    tunnel: None,
                },
                token,
            ),
            BridgeChannel::GptChat => (
                Endpoint::Local {
                    access: loopback::Access::for_gpt_test(&token),
                    tunnel: None,
                },
                token,
            ),
        };
        let slot = channels.get_mut(id);
        let mut running = start_listener(
            listener,
            port,
            folder.to_string_lossy().into_owned(),
            gateway,
            endpoint,
            Arc::clone(&slot.logs),
            Arc::new(|_| {}),
        )
        .unwrap();
        running.activate();
        slot.running = Some(running);
        saved.set_workspace(id, &folder.to_string_lossy());
        let mut client = Client {
            port,
            id,
            token,
            session: String::new(),
        };
        let (head, _) = client.post("initialize", json!({"protocolVersion":"2025-11-25"}));
        client.session = head
            .lines()
            .find_map(|line| line.strip_prefix("Mcp-Session-Id: "))
            .unwrap()
            .to_owned();
        for _ in 0..warmups {
            client.read();
        }
        clients.push(client);
    }
    clients
}

#[test]
#[ignore = "opt-in isolated release runtime benchmark"]
fn c6_four_channel_runtime_benchmark() {
    if cfg!(debug_assertions) {
        panic!("benchmark requires cargo test --release");
    }
    let (_temp, root) = temp_workspace();
    let mut channels = Channels::default();
    let mut saved = SavedWebBridgeConfig::default();
    let mut phases = vec![idle_phase("test_host_idle")];

    let clients = start_fixture(&root, &mut channels, &mut saved, MAX_LOG_ENTRIES);
    thread::sleep(Duration::from_secs(1));
    phases.push(idle_phase("four_listeners_idle"));

    // Compare identical populated channel snapshots, not different binaries.
    // This includes production channel projection and JSON serialization, but
    // excludes shared configuration envelope, Tauri IPC and frontend rendering.
    let encode = |ids: &[BridgeChannel]| {
        let data: BTreeMap<_, _> = ids
            .iter()
            .map(|id| {
                (
                    *id,
                    crate::web_bridge::matrix::snapshot_channel(
                        &saved,
                        &channels,
                        *id,
                        (false, None),
                    )
                    .unwrap(),
                )
            })
            .collect();
        serde_json::to_vec(&data).unwrap()
    };
    let all = BridgeChannel::ALL;
    let iterations = 1000;
    let mut full = Vec::new();
    let mut partial = Vec::new();
    let mut full_bytes = 0;
    let mut partial_bytes = 0;
    for i in 0..iterations {
        let single = [all[i % all.len()]];
        let measure = |ids: &[BridgeChannel], times: &mut Vec<f64>, bytes: &mut usize| {
            let now = Instant::now();
            let payload = black_box(encode(ids));
            times.push(now.elapsed().as_secs_f64() * 1e6);
            *bytes += payload.len();
        };
        if i % 2 == 0 {
            measure(&all, &mut full, &mut full_bytes);
            measure(&single, &mut partial, &mut partial_bytes);
        } else {
            measure(&single, &mut partial, &mut partial_bytes);
            measure(&all, &mut full, &mut full_bytes);
        }
    }
    let snapshot_stats = json!({"iterations_each":iterations,
        "full":{"p50_us":percentile(&mut full,0.5),"p95_us":percentile(&mut full,0.95),"mean_bytes":full_bytes as f64/iterations as f64},
        "partial":{"p50_us":percentile(&mut partial,0.5),"p95_us":percentile(&mut partial,0.95),"mean_bytes":partial_bytes as f64/iterations as f64}});

    let before = process_sample();
    let start = Instant::now();
    let reads_per_channel = 100;
    let mut read_times = Vec::new();
    thread::scope(|scope| {
        let workers: Vec<_> = clients
            .iter()
            .map(|client| {
                scope.spawn(move || {
                    let mut times = Vec::new();
                    for _ in 0..reads_per_channel {
                        let t = Instant::now();
                        client.read();
                        times.push(t.elapsed().as_secs_f64() * 1000.0);
                        thread::sleep(Duration::from_millis(25));
                    }
                    times
                })
            })
            .collect();
        let mut samples = Vec::new();
        while workers.iter().any(|worker| !worker.is_finished()) {
            thread::sleep(Duration::from_millis(100));
            samples.push(process_sample());
        }
        for worker in workers {
            read_times.extend(worker.join().unwrap());
        }
        samples.push(process_sample());
        phases.push(phase_summary(
            "four_listeners_read_load",
            &before,
            &samples,
            start.elapsed().as_secs_f64(),
        ));
    });
    let read_stats = json!({"calls":read_times.len(),"p50_ms":percentile(&mut read_times,0.5),"p95_ms":percentile(&mut read_times,0.95),"wall_s":start.elapsed().as_secs_f64()});
    phases.push(idle_phase("four_listeners_after_load"));

    let mut incomplete = Vec::new();
    for client in &clients {
        for _ in 0..2 {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).unwrap();
            stream
                .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\n")
                .unwrap();
            incomplete.push(stream);
        }
    }
    thread::sleep(Duration::from_millis(100));
    let stop = Instant::now();
    drop(channels.detach(None));
    let stop_ms = stop.elapsed().as_secs_f64() * 1000.0;
    for client in &clients {
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).is_err());
    }
    for mut stream in incomplete {
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut b = [0u8; 1];
        let result = stream.read(&mut b);
        assert!(
            matches!(result, Ok(0))
                || result.as_ref().is_err_and(|e| matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                )),
            "{result:?}"
        );
    }
    for id in all {
        assert!(
            !channels
                .get(id)
                .log_snapshot()
                .unwrap()
                .iter()
                .any(|entry| entry.message.contains("仍在等待系统调用"))
        );
    }
    phases.push(idle_phase("after_four_listeners_stop"));
    let result = json!({"pid":std::process::id(),"logical_processors":std::thread::available_parallelism().unwrap().get(),
        "scope":"release test host; actual four loopback listeners, synthetic Web authorization, no external tunnel processes or GUI",
        "phases":phases,"snapshot":snapshot_stats,"read":read_stats,"stop_ms":stop_ms});
    println!("C6_BENCHMARK={}", result);
}

#[test]
#[ignore = "opt-in sustained load and repeated lifecycle benchmark"]
fn c6_repeated_listener_lifecycle_benchmark() {
    if cfg!(debug_assertions) {
        panic!("benchmark requires release");
    }
    let (_temp, root) = temp_workspace();
    let baseline = process_sample();
    let started = Instant::now();
    let mut rows = Vec::new();
    let mut stop_times = Vec::new();
    let cycles = std::env::var("WEBRIDGE_BENCH_CYCLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20);
    let reads_per_channel = std::env::var("WEBRIDGE_BENCH_READS_PER_CHANNEL")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100);
    assert!((1..=100).contains(&cycles) && (1..=1000).contains(&reads_per_channel));
    let mut total_reads = 0;
    for cycle in 0..cycles {
        let folder = root.join(format!("cycle-{cycle}"));
        fs::create_dir(&folder).unwrap();
        let mut channels = Channels::default();
        let mut saved = SavedWebBridgeConfig::default();
        let clients = start_fixture(&folder, &mut channels, &mut saved, 0);
        // Independent concurrent clients exercise each fresh listener.
        thread::scope(|scope| {
            let handles: Vec<_> = clients
                .iter()
                .map(|client| {
                    scope.spawn(move || {
                        for _ in 0..reads_per_channel {
                            client.read();
                            thread::sleep(Duration::from_millis(10));
                        }
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
        });
        total_reads += 4 * reads_per_channel;
        let active = process_sample();
        let mut incomplete = Vec::new();
        for client in &clients {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).unwrap();
            stream
                .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\n")
                .unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            incomplete.push(stream);
        }
        thread::sleep(Duration::from_millis(50));
        let stop = Instant::now();
        drop(channels.detach(None));
        let stop_ms = stop.elapsed().as_secs_f64() * 1000.0;
        assert!(stop_ms < 2000.0, "cycle {cycle} stop took {stop_ms}ms");
        for client in &clients {
            assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).is_err());
            assert!(
                !channels
                    .get(client.id)
                    .log_snapshot()
                    .unwrap()
                    .iter()
                    .any(|entry| entry.message.contains("仍在等待系统调用"))
            );
        }
        for mut stream in incomplete {
            let mut byte = [0u8; 1];
            let result = stream.read(&mut byte);
            assert!(
                matches!(result, Ok(0))
                    || result.as_ref().is_err_and(|e| matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::BrokenPipe
                    )),
                "{result:?}"
            );
        }
        drop(clients);
        drop(channels);
        drop(saved);
        thread::sleep(Duration::from_millis(250));
        let after = process_sample();
        rows.push(json!({"cycle":cycle+1,"stop_ms":stop_ms,"active_private_mib":active.private_bytes as f64/1048576.0,
            "after_private_mib":after.private_bytes as f64/1048576.0,"after_working_mib":after.working_bytes as f64/1048576.0,
            "after_threads":after.threads,"after_handles":after.handles}));
        println!("C6_CYCLE={}", rows.last().unwrap());
        stop_times.push(stop_ms);
        fs::remove_dir_all(folder).unwrap();
    }
    let end = process_sample();
    println!(
        "C6_REPEAT={}",
        json!({"cycles":cycles,"reads_per_channel":reads_per_channel,"reads":total_reads,"wall_s":started.elapsed().as_secs_f64(),
        "baseline_private_mib":baseline.private_bytes as f64/1048576.0,"baseline_threads":baseline.threads,"baseline_handles":baseline.handles,
        "end_private_mib":end.private_bytes as f64/1048576.0,"end_threads":end.threads,"end_handles":end.handles,
        "stop_p50_ms":percentile(&mut stop_times,0.5),"stop_p95_ms":percentile(&mut stop_times,0.95),"rows":rows})
    );
}

#[cfg(feature = "runtime-bench")]
#[test]
#[ignore = "opt-in Rust live allocation and runtime ownership audit"]
fn c6_live_allocation_audit() {
    if cfg!(debug_assertions) {
        panic!("benchmark requires release");
    }
    let (_temp, root) = temp_workspace();
    let started = Instant::now();
    let cycles = std::env::var("WEBRIDGE_BENCH_CYCLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20);
    assert!((1..=100).contains(&cycles));
    let mut readings = Vec::with_capacity(cycles);
    let mut channels = Channels::default();
    let mut saved = SavedWebBridgeConfig::default();
    let baseline = allocations::live();
    for cycle in 0..cycles {
        let folder = root.join("fixture");
        fs::create_dir(&folder).unwrap();
        let clients = start_fixture(&folder, &mut channels, &mut saved, 0);
        let weak: Vec<_> = BridgeChannel::ALL
            .iter()
            .map(|id| {
                let runtime = channels.get(*id).active().unwrap();
                (
                    Arc::downgrade(&runtime.gateway),
                    Arc::downgrade(&runtime.endpoint),
                )
            })
            .collect();
        thread::scope(|scope| {
            let handles: Vec<_> = clients
                .iter()
                .map(|client| {
                    scope.spawn(move || {
                        for _ in 0..5 {
                            client.read();
                        }
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
        });
        drop(channels.detach(None));
        for (gateway, endpoint) in &weak {
            assert!(
                gateway.upgrade().is_none(),
                "gateway retained after stop at cycle {cycle}"
            );
            assert!(
                endpoint.upgrade().is_none(),
                "endpoint retained after stop at cycle {cycle}"
            );
        }
        drop(weak);
        drop(clients);
        // Keep the same channel slots across restarts, as in the real program.
        // Bound logs and saved configuration naturally reach a steady size.
        fs::remove_dir_all(&folder).unwrap();
        thread::sleep(Duration::from_millis(100));
        let mem = process_sample();
        let live = allocations::live();
        readings.push((live.0, live.1, mem.private_bytes, mem.threads, mem.handles));
        println!(
            "C6_ALLOC_CYCLE={}",
            json!({"cycle":cycle+1,"live_bytes":live.0,"live_allocations":live.1,
            "private_mib":mem.private_bytes as f64/1048576.0,"threads":mem.threads,"handles":mem.handles})
        );
    }
    drop(channels);
    drop(saved);
    let end = allocations::live();
    println!(
        "C6_ALLOC_FINAL={}",
        json!({"cycles":cycles,"baseline_live_bytes":baseline.0,"baseline_allocations":baseline.1,
        "end_live_bytes":end.0,"end_allocations":end.1,"first":readings.first(),"last":readings.last(),"wall_s":started.elapsed().as_secs_f64()})
    );
    // After the bounded log rings warm up, the same work must not retain
    // one allocation per read. Allow a small amount of unrelated test-host
    // bookkeeping, but reject systematic growth in the last five cycles.
    if readings.len() >= 10 {
        let previous = readings[readings.len() - 5];
        let last = *readings.last().unwrap();
        assert!(
            last.0 <= previous.0 + 1024 && last.1 <= previous.1 + 4,
            "live allocation growth after warmup: {} bytes, {} allocations",
            last.0 as i64 - previous.0 as i64,
            last.1 as i64 - previous.1 as i64
        );
    }
}

#[test]
#[ignore = "E6 isolated sustained four-channel release workload"]
fn e6_sustained_four_channel_runtime() {
    if cfg!(debug_assertions) {
        panic!("release required");
    }
    let seconds = std::env::var("WEBRIDGE_E6_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(120);
    assert!((60..=360).contains(&seconds));
    let (_temp, root) = temp_workspace();
    let mut channels = Channels::default();
    let mut saved = SavedWebBridgeConfig::default();
    let clients = start_fixture(&root, &mut channels, &mut saved, 40);
    let baseline = process_sample();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(seconds);
    let mut samples = Vec::new();
    let mut rows = Vec::new();
    let mut results = Vec::new();
    thread::scope(|scope| {
        let workers: Vec<_> = clients
            .into_iter()
            .map(|mut client| {
                scope.spawn(move || {
                    let mut times = Vec::new();
                    let mut reconnects = 0usize;
                    let mut next_reconnect = Instant::now() + Duration::from_secs(30);
                    while Instant::now() < deadline {
                        if Instant::now() >= next_reconnect {
                            let old = std::mem::take(&mut client.session);
                            let (head, _) =
                                client.post("initialize", json!({"protocolVersion":"2025-11-25"}));
                            client.session = head
                                .lines()
                                .find_map(|line| line.strip_prefix("Mcp-Session-Id: "))
                                .unwrap()
                                .to_owned();
                            assert_ne!(client.session, old);
                            reconnects += 1;
                            next_reconnect += Duration::from_secs(30);
                        }
                        let t = Instant::now();
                        client.read();
                        times.push(t.elapsed().as_secs_f64() * 1000.0);
                        thread::sleep(Duration::from_millis(100));
                    }
                    (client, times, reconnects)
                })
            })
            .collect();
        while Instant::now() < deadline {
            thread::sleep(
                Duration::from_secs(5).min(deadline.saturating_duration_since(Instant::now())),
            );
            let data: Vec<_> = BridgeChannel::ALL
                .iter()
                .map(|id| {
                    json!(
                        crate::web_bridge::matrix::snapshot_channel(
                            &saved,
                            &channels,
                            *id,
                            (false, None)
                        )
                        .unwrap()
                    )
                })
                .collect();
            for state in &data {
                assert_eq!(state["diagnostics"]["listener"], "listening");
                assert_eq!(state["diagnostics"]["client"], "session_observed");
                assert_eq!(state["diagnostics"]["observations"]["tool_errors"], 0);
            }
            let sample = process_sample();
            let row = json!({"elapsed_s":start.elapsed().as_secs_f64(),"private_mib":sample.private_bytes as f64/1048576.0,
                "working_mib":sample.working_bytes as f64/1048576.0,"threads":sample.threads,"handles":sample.handles,
                "successes":data.iter().map(|d|d["diagnostics"]["observations"]["tool_successes"].as_u64().unwrap()).collect::<Vec<_>>()});
            println!("E6_SAMPLE={row}");
            rows.push(row);
            samples.push(sample);
        }
        for worker in workers {
            results.push(worker.join().unwrap());
        }
    });
    samples.push(process_sample());
    let load = phase_summary(
        "sustained",
        &baseline,
        &samples,
        start.elapsed().as_secs_f64(),
    );
    let mut all_times = Vec::new();
    let mut per_channel = Vec::new();
    for (client, times, reconnects) in &mut results {
        assert!(!times.is_empty() && *reconnects > 0);
        per_channel.push(
            json!({"channel":format!("{:?}",client.id),"reads":times.len(),"reconnects":reconnects,
            "p50_ms":percentile(times,0.5),"p95_ms":percentile(times,0.95)}),
        );
        all_times.extend_from_slice(times);
    }
    let stop = Instant::now();
    drop(channels.detach(None));
    let stop_ms = stop.elapsed().as_secs_f64() * 1000.0;
    for (client, _, _) in &results {
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, client.port)).is_err());
    }
    println!(
        "E6_SUSTAINED={}",
        json!({"duration_s":seconds,"reads":all_times.len(),"reconnects":results.iter().map(|r|r.2).sum::<usize>(),
        "p50_ms":percentile(&mut all_times,0.5),"p95_ms":percentile(&mut all_times,0.95),"channels":per_channel,
        "resource":load,"stop_ms":stop_ms,"samples":rows})
    );
}
