//! Opt-in test executable: real frontend, production IPC and HTTP listeners.
 //! Never activates public tunnels, startup registry or production credentials.
use crate::{
    credentials::{CredentialStore, WindowsCredentialStore, begin_test_namespace},
    tray::{MAIN_WINDOW_LABEL, ensure_main_window, sync_main_webview_to_client},
    web_bridge::{self, BridgeChannel, PermissionLevel, SavedWebBridgeConfig, WebBridgeState,
        config_and_state::{load_saved_config, write_saved_config}},
};
use serde_json::{Value, json};
use std::{fs, io::{Read, Write}, net::{Ipv4Addr, TcpStream}, path::{Path, PathBuf},
    sync::Mutex, thread, time::{Duration, Instant}};
use tauri::{AppHandle, Manager, State, WindowEvent};

const STUDIO: &str = "google_studio";
const DEEPSEEK: &str = "deepseek_web";
const ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";

#[derive(Default)]
struct Reply(Mutex<Option<Value>>);

#[tauri::command]
fn d5_local_reply(state: State<'_, Reply>, result: Value) {
    if let Ok(mut slot) = state.0.lock() { *slot = Some(result); }
}

fn ensure(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}

fn evaluate(app: &AppHandle, body: &str) -> Result<Value, String> {
    let state = app.state::<Reply>();
    *state.0.lock().map_err(|_| "reply lock")? = None;
    let window=app.get_webview_window(MAIN_WINDOW_LABEL).ok_or("test window missing")?;
    let script=format!("void (async()=>{{const invoke=window.__TAURI_INTERNALS__.invoke; try {{const result=await (async()=>{{{body}}})(); await invoke('d5_local_reply',{{result:{{ok:true,value:result}}}});}} catch (_) {{await invoke('d5_local_reply',{{result:{{ok:false}}}});}}}})()");
    window.eval(&script).map_err(|_| "test window eval failed")?;
    let deadline=Instant::now()+Duration::from_secs(15);
    loop {
        if let Some(value)=state.0.lock().map_err(|_| "reply lock")?.take() {
            ensure(value["ok"]==true,"production IPC rejected test operation")?;
            return Ok(value["value"].clone());
        }
        if Instant::now()>=deadline { return Err("production IPC reply timed out".into()); }
        thread::sleep(Duration::from_millis(50));
    }
}

struct Client { port:u16, token:String, session:String, path:&'static str, fixture:&'static str }
impl Client {
    fn from_reply(value:&Value,path:&'static str,fixture:&'static str) -> Result<Self,String> {
        let url=tauri::Url::parse(value["url"].as_str().ok_or("connection URL missing")?).map_err(|_|"invalid connection URL")?;
        ensure(url.scheme()=="http" && url.host_str()==Some("127.0.0.1") && url.path()==path,"unexpected endpoint")?;
        let token=value["token"].as_str().filter(|v|!v.is_empty()).ok_or("connection token missing")?.to_owned();
        Ok(Self{port:url.port().ok_or("connection port missing")?, token,session:String::new(),path,fixture})
    }

    fn request(&self, method:&str, token:&str, session:&str, origin:&str, body:&str) -> Result<(u16,String,String),String> {
        let mut stream=TcpStream::connect_timeout(&std::net::SocketAddr::from((Ipv4Addr::LOCALHOST,self.port)),Duration::from_secs(2)).map_err(|_|"local connection failed")?;
        stream.set_read_timeout(Some(Duration::from_secs(4))).map_err(|_|"read timeout setup")?;
        stream.set_write_timeout(Some(Duration::from_secs(4))).map_err(|_|"write timeout setup")?;
        let auth=if token.is_empty(){String::new()}else{format!("Authorization: Bearer {token}\r\n")};
        let session=if session.is_empty(){String::new()}else{format!("Mcp-Session-Id: {session}\r\n")};
        let preflight=if method=="OPTIONS"{"Access-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: authorization,content-type,mcp-session-id\r\nAccess-Control-Request-Private-Network: true\r\n"}else{""};
        write!(stream,"{method} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\n{auth}{session}{preflight}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",self.path,self.port,body.len()).map_err(|_|"request write failed")?;
        let mut wire=String::new();
        stream.read_to_string(&mut wire).map_err(|_|"response read failed")?;
        let (head,payload)=wire.split_once("\r\n\r\n").ok_or("invalid HTTP response")?;
        let status=head.split_whitespace().nth(1).and_then(|v|v.parse().ok()).ok_or("invalid HTTP status")?;
        Ok((status,head.into(),payload.into()))
    }

    fn rpc(&self, token:&str, session:&str, origin:&str, method:&str, params:Value) -> Result<(u16,String,String),String> {
        self.request("POST",token,session,origin,&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())
    }

    fn initialize(&mut self) -> Result<(),String> {
        let (status,head,_)=self.rpc(&self.token,"",ORIGIN,"initialize",json!({"protocolVersion":"2025-11-25"}))?;
        ensure(status==200,"initialize did not succeed")?;
        self.session=head.lines().find_map(|line|line.strip_prefix("Mcp-Session-Id: ")).ok_or("missing session ID")?.to_owned();
        Ok(())
    }

    fn read_fixture(&self) -> Result<(),String> {
        let (status,_,body)=self.rpc(&self.token,&self.session,ORIGIN,"tools/call",json!({"name":"read_files","arguments":{"paths":["fixture.txt"]}}))?;
        let value:Value=serde_json::from_str(&body).map_err(|_|"invalid read JSON")?;
        ensure(status==200 && value["result"]["isError"]==false && body.contains(self.fixture),"workspace read failed or cross-channel content")
    }

    fn check_readonly(&self) -> Result<(),String> {
        let (status,_,body)=self.rpc(&self.token,&self.session,ORIGIN,"tools/list",json!({}))?;
        ensure(status==200 && body.contains("read_files") && !body.contains("\"name\":\"edit_file\"") && !body.contains("\"name\":\"run_powershell\""),"read-only tool exposure incorrect")
    }
}

const START: &str = r#"
const batch=await invoke('set_channels_batch',{channels:[{channel_id:'google_studio',enabled:true},{channel_id:'deepseek_web',enabled:true}]});
if(batch.some(row=>row.error)) throw Error('batch start failed');
return {matrix:await invoke('get_channel_matrix'),studio:await invoke('gemini_web_loopback_connection',{channel:'google_studio'}),deepseek:await invoke('gemini_web_loopback_connection',{channel:'deepseek_web'})};
"#;
const STOP: &str = r#"
const batch=await invoke('set_channels_batch',{channels:[{channel_id:'google_studio',enabled:false},{channel_id:'deepseek_web',enabled:false}]});
if(batch.some(row=>row.error)) throw Error('batch stop failed');
return await invoke('get_channel_matrix');
"#;

fn check_matrix(matrix:&Value, running:bool) -> Result<(),String> {
    for id in [STUDIO,DEEPSEEK] {
        ensure(matrix["channels"][id]["running"]==running,"local channel running state mismatch")?;
    }
    for id in ["gemini_web","gpt_chat"] {
        ensure(matrix["channels"][id]["running"]==false,"unexpected public channel activation")?;
    }
    Ok(())
}

fn check_ports_closed(clients:&[&Client]) -> Result<(),String> {
    for client in clients {
        ensure(TcpStream::connect_timeout(&std::net::SocketAddr::from((Ipv4Addr::LOCALHOST,client.port)),Duration::from_millis(300)).is_err(),"listener remains reachable after stop")?;
    }
    Ok(())
}

fn execute(app:&AppHandle, config:&Path) -> Result<Value,String> {
    ensure_main_window(app).map_err(|_|"native window create failed")?;
    let deadline=Instant::now()+Duration::from_secs(15);
    loop {
        thread::sleep(Duration::from_millis(250));
        if evaluate(app,"return !!document.querySelector('.wb-shell');").is_ok_and(|v|v==true) {break;}
        if Instant::now()>=deadline {return Err("frontend not ready".into());}
    }
    let initial=evaluate(app,"return await invoke('get_channel_matrix');")?;
    check_matrix(&initial,false)?;
    let result=evaluate(app,START)?;
    check_matrix(&result["matrix"],true)?;
    let mut studio=Client::from_reply(&result["studio"],"/mcp","D5-STUDIO-FIXTURE")?;
    let mut deepseek=Client::from_reply(&result["deepseek"],"/deepseek/mcp","D5-DEEPSEEK-FIXTURE")?;
    ensure(studio.token!=deepseek.token && studio.port!=deepseek.port,"channel authentication/port not isolated")?;
    for client in [&mut studio,&mut deepseek] {
        let (status,headers,_)=client.request("OPTIONS","","",ORIGIN,"")?;
        ensure(status==204 && headers.to_ascii_lowercase().contains("access-control-allow-origin:"),"CORS preflight failed")?;
        ensure(client.rpc("","",ORIGIN,"initialize",json!({}))?.0==401,"missing authentication not rejected")?;
        ensure(client.rpc(&client.token,"","https://untrusted.invalid","initialize",json!({}))?.0==403,"untrusted origin not rejected")?;
        client.initialize()?;
        client.check_readonly()?;
        client.read_fixture()?;
    }
    ensure(studio.rpc(&deepseek.token,"",ORIGIN,"initialize",json!({}))?.0==401,"cross-channel bearer accepted")?;
    ensure(deepseek.rpc(&studio.token,"",ORIGIN,"initialize",json!({}))?.0==401,"cross-channel bearer accepted")?;
    ensure(studio.rpc(&studio.token,&deepseek.session,ORIGIN,"tools/list",json!({}))?.0==404,"cross-channel session accepted")?;
    ensure(deepseek.rpc(&deepseek.token,&studio.session,ORIGIN,"tools/list",json!({}))?.0==404,"cross-channel session accepted")?;
    let matrix=evaluate(app,"return await invoke('get_channel_matrix');")?;
    for id in [STUDIO,DEEPSEEK] {
        ensure(matrix["channels"][id]["loopback_guide"]["receivedRequest"]==true,"actual guide state not propagated")?;
    }
    let stopped=evaluate(app,STOP)?;
    check_matrix(&stopped,false)?;
    check_ports_closed(&[&studio,&deepseek])?;
    let restart=evaluate(app,START)?;
    check_matrix(&restart["matrix"],true)?;
    let mut s2=Client::from_reply(&restart["studio"],"/mcp","D5-STUDIO-FIXTURE")?;
    let mut d2=Client::from_reply(&restart["deepseek"],"/deepseek/mcp","D5-DEEPSEEK-FIXTURE")?;
    ensure(s2.token==studio.token && d2.token==deepseek.token,"credential persistence failed")?;
    s2.initialize()?; d2.initialize()?; s2.read_fixture()?; d2.read_fixture()?;
    let stopped=evaluate(app,STOP)?;
    check_matrix(&stopped,false)?;
    check_ports_closed(&[&s2,&d2])?;
    let persisted=load_saved_config(config).map_err(|_|"config reread failed")?;
    for id in [BridgeChannel::Local,BridgeChannel::DeepSeek] {
        let channel=persisted.channel_config(id);
        ensure(!channel.enabled && !channel.autostart && channel.permission_level==PermissionLevel::ReadOnly,"persisted stop/permission state mismatch")?;
    }
    Ok(json!({"status":"PASS","actual_ipc":true,"actual_http":true,"windows_test_credentials":true,
        "local_channels":2,"start_stop_rounds":2,"successful_reads":4,"preflight_success":2,
        "rejected_missing_auth":2,"rejected_origins":2,"rejected_cross_token":2,"rejected_cross_session":2,
        "credential_persistence":true,"guide_state":true,"ports_closed":true,"public_channels_started":0}))
}

pub fn run() {
    let output=std::env::var_os("WEBRIDGE_D5_DIR").map(PathBuf::from).expect("explicit test output directory required");
    assert!(output.is_absolute() && output.is_dir() && !output.join("report.json").exists());
    assert_eq!(std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").map(PathBuf::from),Some(output.join("webview-data")));
    let namespace=crate::security::random_prefixed_id("d5-test-");
    begin_test_namespace(namespace.clone());
    let mut context=tauri::generate_context!();
    context.config_mut().identifier=format!("com.webridge.{namespace}");
    context.config_mut().product_name=Some("WeBridge D5 local acceptance".into());
    let report_dir=output.clone();
    let app=tauri::Builder::default().manage(WebBridgeState::default()).manage(Reply::default())
        .invoke_handler(webridge_invoke_handler![d5_local_reply])
        .setup(move |app|{
            let data=app.path().app_data_dir()?;
            if data.exists(){return Err("isolated data directory unexpectedly exists".into());}
            fs::create_dir_all(&data)?;
            let config=data.join("webridge.json");
            let mut saved=SavedWebBridgeConfig::default();
            saved.onboarding_completed=true;
            saved.wake_on_approval=false;
            for (id,name,content) in [(BridgeChannel::Local,"studio","D5-STUDIO-FIXTURE"),(BridgeChannel::DeepSeek,"deepseek","D5-DEEPSEEK-FIXTURE")] {
                let folder=report_dir.join(name);
                fs::create_dir(&folder)?;
                fs::write(folder.join("fixture.txt"),content)?;
                let c=saved.channel_mut(id);
                c.workspace_path=Some(folder.to_string_lossy().into_owned());
                c.bind_port=Some(0);
                c.permission_level=PermissionLevel::ReadOnly;
                c.shell_enabled=false;
                c.extension_origin=Some(ORIGIN.into());
            }
            write_saved_config(&config,&saved).map_err(std::io::Error::other)?;
            let handle=app.handle().clone();
            let result_dir=report_dir.clone();
            thread::spawn(move||{
                let result=execute(&handle,&config);
                crate::shutdown_web_bridge(&handle);
                let mut cleanup=true;
                for id in ["ai-studio-loopback","webridge-deepseek-loopback","webridge-gpt-chat-loopback","runtime-api-key"] {
                    cleanup &= WindowsCredentialStore::for_credential_id(id).and_then(|store|store.delete_runtime_api_key().and_then(|_|store.runtime_api_key_metadata()).map(|m|!m.has_runtime_key)).unwrap_or(false);
                }
                let mut report=result.unwrap_or_else(|error|json!({"status":"FAIL","error":error}));
                report["credential_cleanup"]=json!(cleanup);
                let ok=report["status"]=="PASS" && cleanup;
                let _=fs::write(result_dir.join("report.json"),serde_json::to_vec_pretty(&report).unwrap());
                handle.exit(if ok{0}else{2});
            });
            Ok(())
        })
        .on_window_event(|window,event|{
            if window.label()==MAIN_WINDOW_LABEL && let WindowEvent::Resized(size)=event {
                let _=sync_main_webview_to_client(window.app_handle(),*size);
            }
        })
        .build(context).expect("isolated D5 app build");
    app.run(|_,event|if let tauri::RunEvent::ExitRequested{code:None,api,..}=event{api.prevent_exit();});
}
