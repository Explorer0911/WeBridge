//! Opt-in desktop measurement binary; never included in the distributed application.
//! Uses the actual production frontend and native window helper, but only
//! synthetic in-memory IPC data. No credential, config, update or autostart access.
use serde_json::{Value, json};
use std::{fs, path::{Path, PathBuf}, sync::{Mutex, atomic::{AtomicU64, Ordering}}, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent, RunEvent};
use webridge_lib::tray::{ensure_main_window, MAIN_WINDOW_LABEL, sync_main_webview_to_client};

const IDS: [&str; 4] = ["gemini_web", "google_studio", "deepseek_web", "gpt_chat"];
#[derive(Default)]
struct Fixture {
    revision: AtomicU64,
    full: AtomicU64,
    partial: AtomicU64,
    channels_read: AtomicU64,
    dom: Mutex<Option<(bool, bool)>>,
    focus: Mutex<String>,
    native_probe: Mutex<Option<Value>>,
}

#[tauri::command]
fn get_channel_matrix(state: State<'_, Fixture>, channel_ids: Option<Vec<String>>, channel_id: Option<String>) -> Value {
    let scope = channel_ids.or_else(|| channel_id.map(|id| vec![id]));
    if scope.is_none() { state.full.fetch_add(1, Ordering::Relaxed); } else { state.partial.fetch_add(1, Ordering::Relaxed); }
    let mut channels = serde_json::Map::new();
    let revision = state.revision.load(Ordering::Acquire);
    for (index, id) in IDS.iter().enumerate() {
        if scope.as_ref().is_some_and(|ids| !ids.iter().any(|entry| entry == id)) { continue; }
        state.channels_read.fetch_add(1, Ordering::Relaxed);
        let folder = format!("C:\\C6 benchmark\\{id}");
        let logs: Vec<_> = (0..40).map(|i| json!({
            "tsMs": 1797000000000u64 + i*1000, "message":format!("MCP 工具调用: read_files (synthetic event {i})"),
            "channel_id":id, "workspace_path":folder
        })).collect();
        let port = 38449 + index;
        channels.insert(id.to_string(), json!({
            "channel_id":id,"workspace_path":folder,"enabled":true,"status":"ready","running":true,"port":port,
            "config":{"enabled":true,"bind_port":port,"workspace_path":folder,"follow_global_workspace":false,"permission_level":"auto_read",
                "shell_enabled":true,"shell_auto_approve":false,"autostart":false,"bridge_endpoint_note":null,"tunnel_id":null,"extension_origin":null},
            "mcp_url":format!("http://127.0.0.1:{port}/mcp"),"listening_addr":format!("127.0.0.1:{port}"),"active_sessions":1,
            "last_error":null,"connection_detail":null,"runtime_key_saved":false,"runtime_key_length":null,
            "pending":[],"recent_changes":[],"logs":logs,"preset_tasks":[],
            "loopback_guide":if index==1 || index==2 {json!({"receivedRequest":true})} else {Value::Null},
            "web_connection":if index==0 {json!({"tunnel":{"mode":"tailscale","state":"ready","publicBaseUrl":"https://benchmark.invalid","detail":null,"severity":null},"pending_oauth":[],"approved_clients":[]})} else {Value::Null}
        }));
    }
    json!({"revision":revision,"focused_channel":state.focus.lock().unwrap().as_str(),
        "global_defaults":{"theme":"default","workspace_path":null,"recent_folders":[],"remember_folders":true},
        "shared_settings":{"onboarding_completed":true,"tunnel_mode":"tailscale","tailscale_engine":"embedded","tailscale_hostname":"benchmark",
            "allow_list_files":true,"wake_on_approval":false,"presets":[]},"channels":channels})
}

#[tauri::command]
fn focus_channel(state: State<'_, Fixture>, channel_id: String) -> Result<(),String> {
    if !IDS.contains(&channel_id.as_str()) { return Err("invalid benchmark channel".into()); }
    *state.focus.lock().unwrap() = channel_id;
    Ok(())
}

#[tauri::command]
fn bench_dom(state: State<'_, Fixture>, ready: bool, hidden: bool) {
    *state.dom.lock().unwrap() = Some((ready,hidden));
}

#[tauri::command]
fn bench_native_probe(state: State<'_, Fixture>, result: Value) {
    *state.native_probe.lock().unwrap() = Some(result);
}

fn check_frontend_native_minimize(app: &AppHandle) -> Result<(),String> {
    let state=app.state::<Fixture>();
    *state.native_probe.lock().unwrap()=None;
    let window=app.get_webview_window(MAIN_WINDOW_LABEL).ok_or("no window")?;
    window.eval(r#"void window.__TAURI_INTERNALS__.invoke('plugin:window|is_minimized',{label:'main'}).then(value=>window.__TAURI_INTERNALS__.invoke('bench_native_probe',{result:{value}}),error=>window.__TAURI_INTERNALS__.invoke('bench_native_probe',{result:{error:String(error)}}))"#).map_err(|e|e.to_string())?;
    let deadline=Instant::now()+Duration::from_secs(5);
    while Instant::now()<deadline {
        if let Some(value)=state.native_probe.lock().unwrap().as_ref() {
            return if value["value"]==true {Ok(())} else {Err(format!("frontend native minimize probe: {value}"))};
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("frontend native minimize probe timeout".into())
}

fn counters(app: &AppHandle) -> (u64,u64,u64) {
    let state = app.state::<Fixture>();
    (state.full.load(Ordering::Relaxed), state.partial.load(Ordering::Relaxed), state.channels_read.load(Ordering::Relaxed))
}

fn phase(app: &AppHandle, dir: &Path, name: &str) -> Result<(),String> {
    let (full,partial,channels) = counters(app);
    let unix_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let row=json!({"phase":name,"unix_ms":unix_ms,"full":full,"partial":partial,"channels_read":channels});
    use std::io::Write;
    let mut file=fs::OpenOptions::new().create(true).append(true).open(dir.join("phases.jsonl")).map_err(|e|e.to_string())?;
    writeln!(file,"{row}").map_err(|e|e.to_string())
}

fn inspect_dom(app: &AppHandle, hidden: bool) -> Result<(),String> {
    let state = app.state::<Fixture>();
    *state.dom.lock().unwrap() = None;
    let deadline=Instant::now()+Duration::from_secs(12);
    let script=r#"void window.__TAURI_INTERNALS__.invoke('bench_dom',{ready:!!document.querySelector('.wb-shell')&&document.body.innerText.includes('C6 benchmark'),hidden:document.hidden})"#;
    while Instant::now()<deadline {
        let window=app.get_webview_window(MAIN_WINDOW_LABEL).ok_or("no benchmark window")?;
        window.eval(script).map_err(|e|e.to_string())?;
        thread::sleep(Duration::from_millis(250));
        if state.dom.lock().unwrap().as_ref()==Some(&(true,hidden)) { return Ok(()); }
    }
    Err(format!("DOM readiness/visibility not observed: {:?}",*state.dom.lock().unwrap()))
}

fn emit_events(app: &AppHandle, count: usize) -> Result<(),String> {
    let state=app.state::<Fixture>();
    for i in 0..count {
        let revision=state.revision.fetch_add(1,Ordering::AcqRel)+1;
        app.emit("gemini-web-changed",json!({"revision":revision,"channel_id":IDS[i%4]})).map_err(|e|e.to_string())?;
    }
    Ok(())
}

fn run_bench(app: &AppHandle, dir: &Path) -> Result<Value,String> {
    phase(app,dir,"host_idle")?;
    thread::sleep(Duration::from_secs(8));
    phase(app,dir,"opening_1")?;
    let start=Instant::now();
    let window=ensure_main_window(app).map_err(|e|e.to_string())?;
    inspect_dom(app,false)?;
    let open_1_ms=start.elapsed().as_secs_f64()*1000.0;
    phase(app,dir,"visible_idle")?;
    thread::sleep(Duration::from_secs(10));
    let before=counters(app);
    phase(app,dir,"event_burst")?;
    emit_events(app,1000)?;
    thread::sleep(Duration::from_secs(4));
    let after=counters(app);
    let burst_queries=(after.0-before.0)+(after.1-before.1);
    if burst_queries==0 || burst_queries>=1000 { return Err(format!("invalid burst query count {burst_queries}")); }
    phase(app,dir,"minimizing")?;
    window.minimize().map_err(|e|e.to_string())?;
    // On some Windows/WebView2 versions minimized windows are not marked hidden.
    // Record the observed behavior rather than asserting an undocumented guarantee.
    let deadline=Instant::now()+Duration::from_secs(5);
    while !window.is_minimized().map_err(|e|e.to_string())? {
        if Instant::now()>=deadline { return Err("native minimize not observed".into()); }
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_secs(2));
    check_frontend_native_minimize(app)?;
    let hidden=inspect_dom(app,true).is_ok();
    let before_hidden=counters(app);
    phase(app,dir,"minimized")?;
    emit_events(app,100)?;
    // Span the periodic full reconciliation interval as well as the burst.
    thread::sleep(Duration::from_secs(22));
    let after_hidden=counters(app);
    let minimized_queries=(after_hidden.0-before_hidden.0)+(after_hidden.1-before_hidden.1);
    if minimized_queries!=0 { return Err(format!("minimized page queried {minimized_queries} times")); }
    phase(app,dir,"restoring")?;
    window.unminimize().map_err(|e|e.to_string())?;
    inspect_dom(app,false)?;
    let deadline=Instant::now()+Duration::from_secs(5);
    while counters(app).0==after_hidden.0 {
        if Instant::now()>=deadline { return Err("no full reconciliation after restore".into()); }
        thread::sleep(Duration::from_millis(50));
    }
    let restored_full_queries=counters(app).0-after_hidden.0;
    phase(app,dir,"closing_1")?;
    window.close().map_err(|e|e.to_string())?;
    wait_closed(app)?;
    phase(app,dir,"closed_1")?;
    thread::sleep(Duration::from_secs(12));
    phase(app,dir,"opening_2")?;
    let start=Instant::now();
    let reopened=ensure_main_window(app).map_err(|e|e.to_string())?;
    inspect_dom(app,false)?;
    let open_2_ms=start.elapsed().as_secs_f64()*1000.0;
    phase(app,dir,"reopened_idle")?;
    thread::sleep(Duration::from_secs(10));
    reopened.close().map_err(|e|e.to_string())?;
    wait_closed(app)?;
    phase(app,dir,"closed_2")?;
    thread::sleep(Duration::from_secs(12));
    phase(app,dir,"finished")?;
    Ok(json!({"open_1_ms":open_1_ms,"open_2_ms":open_2_ms,"burst_events":1000,
        "burst_full_queries":after.0-before.0,"burst_partial_queries":after.1-before.1,
        "burst_channels_read":after.2-before.2,"minimized_document_hidden":hidden,"minimized_queries":minimized_queries,"restored_full_queries":restored_full_queries}))
}

fn wait_closed(app: &AppHandle) -> Result<(),String> {
    let deadline=Instant::now()+Duration::from_secs(8);
    while Instant::now()<deadline {
        if app.get_webview_window(MAIN_WINDOW_LABEL).is_none() { return Ok(()); }
        thread::sleep(Duration::from_millis(50));
    }
    Err("benchmark WebView was not destroyed".into())
}

fn main() {
    let dir=std::env::var_os("WEBRIDGE_BENCH_DIR").map(PathBuf::from).expect("explicit isolated benchmark directory required");
    assert!(dir.is_absolute() && dir.is_dir() && !dir.join("phases.jsonl").exists());
    assert_eq!(std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").map(PathBuf::from),Some(dir.join("webview-data")));
    let mut context=tauri::generate_context!();
    context.config_mut().identifier="com.webridge.runtime-benchmark".into();
    context.config_mut().product_name=Some("WeBridge C6 benchmark".into());
    let app=tauri::Builder::default()
        .manage(Fixture{focus:Mutex::new(IDS[0].into()),..Default::default()})
        .invoke_handler(tauri::generate_handler![get_channel_matrix,focus_channel,bench_dom,bench_native_probe])
        .setup(move |app| {
            let handle=app.handle().clone();
            thread::spawn(move || {
                let result=run_bench(&handle,&dir);
                let (code,report)=match result {Ok(report)=>(0,report),Err(error)=>(2,json!({"error":error}))};
                let _=fs::write(dir.join("report.json"),serde_json::to_vec_pretty(&report).unwrap());
                handle.exit(code);
            });
            Ok(())
        })
        .on_window_event(|window,event| {
            if window.label()!=MAIN_WINDOW_LABEL {return;}
            match event {
                WindowEvent::CloseRequested{api,..}=>{api.prevent_close();let _=window.destroy();}
                WindowEvent::Resized(size)=>{let _=sync_main_webview_to_client(window.app_handle(),*size);}
                _=>{}
            }
        })
        .build(context).expect("isolated desktop benchmark build");
    app.run(|_,event| if let RunEvent::ExitRequested{code:None,api,..}=event{api.prevent_exit();});
}
