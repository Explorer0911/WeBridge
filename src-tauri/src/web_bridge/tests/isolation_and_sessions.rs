use crate::web_bridge::{DEEPSEEK_SESSION_STORE, GPT_SESSION_STORE};
use super::*;

#[test]
fn listeners_isolate_workspace_permissions_approvals_undo_sessions_and_logs() {
    let (temp, web_root) = temp_workspace();
    let (_local_temp, local_root) = temp_workspace();
    let (_next_temp, next_root) = temp_workspace();
    fs::write(web_root.join("web.txt"), "web original").unwrap();
    fs::write(local_root.join("studio.txt"), "studio original").unwrap();
    fs::write(next_root.join("next.txt"), "next workspace").unwrap();

    let start = |root: &Path, endpoint, store, permission| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut gateway = Gateway::with_session_store(
            FilesystemService::active_workspace(root).unwrap(),
            permission,
            true,
            Some(temp.0.join(store)),
        );
        gateway.set_workspace_root(root.to_path_buf());
        let slot = ChannelState::default();
        let mut running = start_listener(
            listener,
            port,
            root.to_str().unwrap().to_owned(),
            gateway,
            endpoint,
            Arc::clone(&slot.logs),
            Arc::new(|_| {}),
        )
        .unwrap();
        running.activate();
        ChannelState {
            running: Some(running),
            ..slot
        }
    };

    let auth = Arc::new(BuiltinOAuth::new());
    let web_token = mint_test_token(
        &Mutex::new(Gateway::new(
            FilesystemService::active_workspace(&web_root).unwrap(),
            PermissionLevel::DirectReadWrite,
            true,
        )),
        &auth,
        "https://demo.trycloudflare.com",
    );
    let auth = Arc::try_unwrap(auth).ok().unwrap();
    let web = start(
        &web_root,
        Endpoint::Web {
            auth: Box::new(auth),
            tunnel: TunnelHandle::ready_for_test("https://demo.trycloudflare.com"),
        },
        WEB_SESSION_STORE,
        PermissionLevel::DirectReadWrite,
    );
    let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
    let local_token = "local-test-token";
    let local = start(
        &local_root,
        Endpoint::Local {
            access: loopback::Access::for_test(local_token, origin),
            tunnel: None,
        },
        LOCAL_SESSION_STORE,
        PermissionLevel::AutoRead,
    );
    let (_gpt_temp, gpt_root) = temp_workspace();
    let (_deepseek_temp, deepseek_root) = temp_workspace();
    fs::write(gpt_root.join("gpt.txt"), "GPT workspace").unwrap();
    let gpt_token = "gpt-test-token";
    let gpt = start(&gpt_root, Endpoint::Local { access: loopback::Access::for_gpt_test(gpt_token), tunnel: None }, GPT_SESSION_STORE, PermissionLevel::ReadOnly);
    let deepseek_token = "deepseek-test-token";
    let deepseek = start(&deepseek_root, Endpoint::Local { access: loopback::Access::for_deepseek_test(deepseek_token), tunnel: None }, DEEPSEEK_SESSION_STORE, PermissionLevel::Approval);
    let gpt_port = gpt.require_active().unwrap().port;
    let deepseek_port = deepseek.require_active().unwrap().port;
    let mut channels = Channels::default();
    *channels.get_mut(BridgeChannel::GptChat) = gpt;
    *channels.get_mut(BridgeChannel::DeepSeek) = deepseek;
    *channels.get_mut(BridgeChannel::Web) = web;
    *channels.get_mut(BridgeChannel::Local) = local;
    let web = channels.get(BridgeChannel::Web);
    let local = channels.get(BridgeChannel::Local);
    let web_port = web.require_active().unwrap().port;
    let local_port = local.require_active().unwrap().port;
    let post = |port, token: &str, session: Option<&str>, method, params| {
        let addr = (Ipv4Addr::LOCALHOST, port);
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let host = if port == web_port {
            "demo.trycloudflare.com".to_owned()
        } else {
            format!("127.0.0.1:{port}")
        };
        let session_header = session
            .map(|id| format!("Mcp-Session-Id: {id}\r\n"))
            .unwrap_or_default();
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        let path = if port == deepseek_port { "/deepseek/mcp" } else { "/mcp" };
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n{session_header}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        ).unwrap();
        let mut wire = String::new();
        stream.read_to_string(&mut wire).unwrap();
        let (head, body) = wire.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    };
    let initialize = |port, token: &str| {
        let (head, _) = post(
            port,
            token,
            None,
            "initialize",
            json!({"protocolVersion":"2025-11-25"}),
        );
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        head.lines()
            .find_map(|line| line.strip_prefix("Mcp-Session-Id: "))
            .unwrap()
            .to_owned()
    };
    // E4: listener/tunnel readiness is not evidence of any remote client.
    let saved_initial=SavedWebBridgeConfig::default();
    for id in BridgeChannel::ALL {
        let state=json!(crate::web_bridge::matrix::snapshot_channel(&saved_initial,&channels,id,(false,None)).unwrap());
        assert_eq!(state["diagnostics"]["listener"],"listening");
        assert_eq!(state["diagnostics"]["client"],"not_observed");
        assert_eq!(state["diagnostics"]["session"],"none");
        assert_eq!(state["diagnostics"]["tool"],"not_observed");
    }
    let web_session = initialize(web_port, &web_token);
    let local_session = initialize(local_port, local_token);
    let gpt_session = initialize(gpt_port, gpt_token);
    let deepseek_session = initialize(deepseek_port, deepseek_token);
    assert!(post(gpt_port, local_token, None, "initialize", json!({})).0.starts_with("HTTP/1.1 401"));
    assert!(post(gpt_port, gpt_token, Some(&deepseek_session), "tools/list", json!({})).0.starts_with("HTTP/1.1 404"));
    let list = post(gpt_port, gpt_token, Some(&gpt_session), "tools/list", json!({})).1;
    assert!(list.contains("read_files") && !list.contains("edit_file") && !list.contains("run_powershell"));
    assert!(list.contains("workspace_context") && list.contains("\"name\":\"filesystem\""));
    let local_list = post(local_port, local_token, Some(&local_session), "tools/list", json!({})).1;
    assert!(!local_list.contains("workspace_context") && !local_list.contains("\"name\":\"filesystem\""));
    let context = post(gpt_port, gpt_token, Some(&gpt_session), "tools/call",
        json!({"name":"workspace_context","arguments":{"detail":"compact"}}));
    assert!(context.0.starts_with("HTTP/1.1 200") && context.1.contains("\"isError\":false"), "{context:?}");
    let directory = post(gpt_port, gpt_token, Some(&gpt_session), "tools/call",
        json!({"name":"filesystem","arguments":{"action":"list","path":".","max_entries":1}}));
    assert!(directory.1.contains("gpt.txt") && !directory.1.contains("web.txt"), "{directory:?}");
    for args in [json!({"action":"list","path":"../"}), json!({"action":"delete","path":"gpt.txt"})] {
        let rejected = post(gpt_port, gpt_token, Some(&gpt_session), "tools/call", json!({"name":"filesystem","arguments":args}));
        assert!(rejected.1.contains("\"isError\":true"), "{rejected:?}");
    }
    let gpt_evidence = || gateway_activity(channels.get(BridgeChannel::GptChat).active()).unwrap().connection_evidence;
    assert_eq!(gpt_evidence().consecutive_tool_errors,2);
    assert_eq!(gpt_evidence().tool_errors,2);
    let expired = post(gpt_port, gpt_token, Some("expired-test-session"), "tools/call",
        json!({"name":"workspace_context","arguments":{}}));
    assert!(expired.0.starts_with("HTTP/1.1 404"));
    assert_eq!(gpt_evidence().last_rejection,Some("session_not_found"));
    assert_eq!(gpt_evidence().rejected_requests,3);
    assert_eq!(gpt_evidence().consecutive_rejections,1);
    let recovered_session = initialize(gpt_port, gpt_token);
    let recovered = post(gpt_port, gpt_token, Some(&recovered_session), "tools/call",
        json!({"name":"filesystem","arguments":{"action":"list","path":"."}}));
    assert!(recovered.1.contains("gpt.txt"));
    assert_eq!(gpt_evidence().consecutive_rejections,0);
    assert_eq!(gpt_evidence().consecutive_tool_errors,0);
    assert_eq!(gpt_evidence().tool_errors,2);
    let read = post(gpt_port, gpt_token, Some(&gpt_session), "tools/call", json!({"name":"read_files","arguments":{"paths":["gpt.txt"]}}));
    assert!(read.1.contains("GPT workspace"), "{read:?}");
    let write = post(gpt_port, gpt_token, Some(&gpt_session), "tools/call", json!({"name":"write_file","arguments":{"path":"gpt.txt","content":"changed"}}));
    assert!(!write.1.contains("\"isError\":false"), "{write:?}");
    assert_eq!(fs::read_to_string(gpt_root.join("gpt.txt")).unwrap(), "GPT workspace");
    assert!(
        post(
            web_port,
            &web_token,
            Some(&local_session),
            "tools/list",
            json!({})
        )
        .0
        .starts_with("HTTP/1.1 404")
    );
    assert!(
        post(
            local_port,
            local_token,
            Some(&web_session),
            "tools/list",
            json!({})
        )
        .0
        .starts_with("HTTP/1.1 404")
    );
    let web_store = fs::read_to_string(temp.0.join(WEB_SESSION_STORE)).unwrap();
    let local_store = fs::read_to_string(temp.0.join(LOCAL_SESSION_STORE)).unwrap();
    let web_session_hash = oauth::sha256_hex(&web_session);
    let local_session_hash = oauth::sha256_hex(&local_session);
    assert!(web_store.contains(&web_session_hash) && !web_store.contains(&local_session_hash));
    assert!(
        local_store.contains(&local_session_hash) && !local_store.contains(&web_session_hash)
    );

    let call = |port, token, session, name, arguments| {
        let (head, body) = post(
            port,
            token,
            Some(session),
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        );
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    let web_call = |name, args| call(web_port, &web_token, &web_session, name, args);
    let local_call = |name, args| call(local_port, local_token, &local_session, name, args);
    assert!(
        web_call("read_files", json!({"paths":["web.txt"]}))
            .to_string()
            .contains("web original")
    );
    assert!(
        local_call("read_files", json!({"paths":["studio.txt"]}))
            .to_string()
            .contains("studio original")
    );
    let web_edit = json!({"path":"web.txt","old_text":"original","new_text":"changed"});
    let local_edit = json!({"path":"studio.txt","old_text":"original","new_text":"changed"});
    assert_eq!(web_call("edit_file", web_edit)["result"]["isError"], false);

    local_call("edit_file", local_edit.clone());
    assert_eq!(
        fs::read_to_string(local_root.join("studio.txt")).unwrap(),
        "studio original"
    );
    let local_runtime = local.require_active().unwrap();
    local_runtime
        .gateway
        .lock()
        .unwrap()
        .set_permission(PermissionLevel::DirectReadWrite);
    assert_eq!(
        local_call("edit_file", local_edit)["result"]["isError"],
        false
    );
    assert_eq!(
        fs::read_to_string(web_root.join("web.txt")).unwrap(),
        "web changed"
    );
    assert_eq!(
        fs::read_to_string(local_root.join("studio.txt")).unwrap(),
        "studio changed"
    );
    assert!(!web_root.join("studio.txt").exists());
    assert!(!local_root.join("web.txt").exists());

    let python = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("runtime/python/python.exe");
    let preset = PresetCommand {
        name: "long-test".into(),
        command: python.to_string_lossy().into_owned(),
        args: vec!["-c".into(), "import time; time.sleep(30)".into()],
        description: String::new(),
    };
    for slot in [web, local] {
        slot.require_active()
            .unwrap()
            .gateway
            .lock()
            .unwrap()
            .set_presets(vec![preset.clone()]);
    }
    let start_task = |result: Value| {
        assert_eq!(result["result"]["isError"], false, "{result}");
        let task: Value =
            serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        task["task_id"].as_str().unwrap().to_owned()
    };
    let task_args = json!({"name":"long-test","request_key":"channel-task"});
    let web_task = start_task(web_call("start_preset_task", task_args.clone()));

    web.require_active()
        .unwrap()
        .gateway
        .lock()
        .unwrap()
        .set_permission(PermissionLevel::Approval);
    local_runtime
        .gateway
        .lock()
        .unwrap()
        .set_permission(PermissionLevel::Approval);
    // E5 invalidates pre-downgrade execution. Start the local workload
    // under its final policy to isolate the effects of the other channel.
    let local_task = start_task(local_call("start_preset_task", task_args));
    assert_ne!(web_task, local_task);
    web_call("request_file_read", json!({"path":"web.txt"}));
    local_call("request_file_read", json!({"path":"studio.txt"}));
    let web_activity = gateway_activity(web.active()).unwrap();
    let local_activity = gateway_activity(local.active()).unwrap();
    assert_eq!(web_activity.pending.len(), 1);
    assert_eq!(local_activity.pending.len(), 1);
    assert_eq!(web_activity.pending[0].path, "web.txt");
    assert_eq!(local_activity.pending[0].path, "studio.txt");
    assert_eq!(web_activity.recent_changes[0].path, "web.txt");
    // The production matrix projection reads the same isolated runtime slots.
    let saved = SavedWebBridgeConfig::default();
    let snapshot = |id| json!(crate::web_bridge::matrix::snapshot_channel(&saved, &channels, id, (false, None)).unwrap());
    let w = snapshot(BridgeChannel::Web);
    let l = snapshot(BridgeChannel::Local);
    let d = snapshot(BridgeChannel::DeepSeek);
    let g = snapshot(BridgeChannel::GptChat);
    assert_eq!(w["status"], "ready");
    assert_eq!(w["web_connection"]["tunnel"]["publicBaseUrl"], "https://demo.trycloudflare.com");
    assert_eq!(l["status"], "ready");
    assert_eq!(d["status"], "ready");
    assert_eq!(g["running"], true);
    for state in [&w,&l,&d,&g] {
        assert_eq!(state["diagnostics"]["client"],"session_observed");
        assert_eq!(state["diagnostics"]["session"],"observed");
        assert!(state["diagnostics"]["observations"]["last_authenticated_ms"].is_u64());
        assert!(state["diagnostics"]["observations"]["last_session_ms"].is_u64());
    }
    assert_eq!(d["diagnostics"]["tool"],"not_observed");
    assert_eq!(d["diagnostics"]["observations"]["tool_successes"],0);
    assert_eq!(d["diagnostics"]["observations"]["rejected_requests"],0);
    assert_eq!(g["diagnostics"]["observations"]["tool_errors"],3);
    assert_eq!(g["diagnostics"]["observations"]["last_rejection"],"session_not_found");
    assert!(g["diagnostics"]["observations"]["last_catalog_ms"].is_u64());
    assert!(!g["diagnostics"].to_string().contains(gpt_token));
    assert!(!g["diagnostics"].to_string().contains(&gpt_session));
    assert_eq!(l["loopback_guide"]["receivedRequest"], true);
    assert_eq!(d["loopback_guide"]["receivedRequest"], true);
    assert!(w["loopback_guide"].is_null() && g["loopback_guide"].is_null());
    assert_eq!(w["pending"][0]["path"], "web.txt");
    assert_eq!(l["pending"][0]["path"], "studio.txt");
    assert_eq!(w["pending"][0]["channel_id"], "gemini_web");
    assert_eq!(l["pending"][0]["channel_id"], "google_studio");
    assert!(w["pending"][0].get("expiresAtMs").is_some());
    assert!(w["recent_changes"][0].get("afterSha256").is_some());
    assert!(w["logs"].as_array().unwrap().iter().any(|log| log.get("tsMs").is_some()));
    assert!(l["web_connection"].is_null() && d["web_connection"].is_null() && g["web_connection"].is_null());
    assert_eq!(local_activity.recent_changes[0].path, "studio.txt");
    {
        let mut web_gateway = web.require_active().unwrap().gateway.lock().unwrap();
        assert!(
            web_gateway
                .review(&local_activity.pending[0].id, true)
                .is_err()
        );
        assert!(
            web_gateway
                .revert_change(&local_activity.recent_changes[0].id)
                .is_err()
        );
    }
    for (slot, own, other) in [
        (web, "web.txt", "studio.txt"),
        (local, "studio.txt", "web.txt"),
    ] {
        let logs = slot.log_snapshot().unwrap();
        assert!(logs.iter().any(|log| log.message.starts_with("直接编辑文件") && log.message.contains(own)));
        assert!(logs.iter().all(|log| !log.message.contains(other)));
    }

    let next_folder = next_root.to_str().unwrap();
    let web = channels.get_mut(BridgeChannel::Web);
    web.running
        .as_mut()
        .unwrap()
        .use_workspace(open_workspace(next_folder).unwrap(), next_folder.to_owned())
        .unwrap();
    let switched = gateway_activity(web.active()).unwrap();
    assert!(
        switched.pending.is_empty()
            && switched.recent_changes.is_empty()
            && switched.preset_tasks.is_empty()
    );
    channels.stop(Some(BridgeChannel::Web));
    assert!(channels.get(BridgeChannel::Web).active().is_none());
    assert!(post(gpt_port, gpt_token, Some(&gpt_session), "tools/list", json!({})).0.starts_with("HTTP/1.1 200"));
    assert!(post(deepseek_port, deepseek_token, Some(&deepseek_session), "tools/list", json!({})).0.starts_with("HTTP/1.1 200"));
    channels.stop(Some(BridgeChannel::GptChat));
    assert!(channels.get(BridgeChannel::GptChat).active().is_none());
    assert!(
        post(
            local_port,
            local_token,
            Some(&local_session),
            "tools/list",
            json!({})
        )
        .0
        .starts_with("HTTP/1.1 200")
    );
    let local_runtime = channels.get(BridgeChannel::Local).require_active().unwrap();
    let unchanged = gateway_activity(Some(local_runtime)).unwrap();
    assert_eq!(unchanged.pending[0].id, local_activity.pending[0].id);
    assert_eq!(
        unchanged.recent_changes[0].id,
        local_activity.recent_changes[0].id
    );
    assert_eq!(unchanged.preset_tasks.len(), 1);
    assert_eq!(unchanged.preset_tasks[0]["task_id"], local_task);
    assert_eq!(
        unchanged.preset_tasks[0]["terminal"], false,
        "{:?}",
        unchanged.preset_tasks
    );
    assert_eq!(unchanged.preset_tasks[0]["cancellation_requested"], false);
    {
        let mut gateway = local_runtime.gateway.lock().unwrap();
        gateway.review(&unchanged.pending[0].id, true).unwrap();
        gateway
            .revert_change(&unchanged.recent_changes[0].id)
            .unwrap();
        gateway.preset_tasks.cancel_local(&local_task).unwrap();
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let activity = gateway_activity(Some(local_runtime)).unwrap();
        if activity.preset_tasks[0]["terminal"] == true {
            assert_eq!(activity.preset_tasks[0]["state"], "cancelled");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "preset cancellation timed out"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(local_root.join("studio.txt")).unwrap(),
        "studio original"
    );
    assert_eq!(
        fs::read_to_string(web_root.join("web.txt")).unwrap(),
        "web changed"
    );
}


#[test]
fn direct_read_write_tools_search_edit_and_undo_revert() {
    let (_temp, root) = temp_workspace();
    fs::write(root.join("notes.md"), "line1\nline2\nline3\n").unwrap();
    fs::write(root.join(".env"), "SECRET=abc").unwrap();

    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    ));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let call = |name: &str, args: Value| {
        let res = init_session_and_call(
            &gateway,
            &auth,
            &token,
            base,
            "tools/call",
            json!({ "name": name, "arguments": args }),
        )["result"]
            .clone();
        let text = res["content"][0]["text"].as_str().unwrap();
        (res["isError"].as_bool().unwrap_or(false), serde_json::from_str::<Value>(text).unwrap())
    };

    // read_file with line range
    let (err, read_val) = call("read_file", json!({"path": "notes.md", "start_line": 2, "end_line": 3}));
    assert!(!err);
    assert_eq!(read_val["content"], "2|line2\n3|line3");

    // Secret Guard still blocks .env even in DirectReadWrite
    let (err, _) = call("read_file", json!({"path": ".env"}));
    assert!(err);

    // search_files finds notes.md but ignores .env
    let (err, search_val) = call("search_files", json!({"query": "line2"}));
    assert!(!err);
    assert_eq!(search_val["matches"][0]["path"], "notes.md");
    let (_, secret_search) = call("search_files", json!({"query": "SECRET"}));
    assert_eq!(secret_search["matches"].as_array().unwrap().len(), 0);

    // write_file creates nested directory & file + Undo deletes it cleanly
    let (err, write_val) = call("write_file", json!({"path": "sub/dir/hello.txt", "content": "hello world"}));
    assert!(!err);
    assert_eq!(write_val["created"], true);
    assert_eq!(fs::read_to_string(root.join("sub/dir/hello.txt")).unwrap(), "hello world");

    // edit_file (search/replace + line-range) + Undo restores prior text
    let (err, _) = call("edit_file", json!({"path": "notes.md", "old_text": "line2", "new_text": "line2_edited"}));
    assert!(!err);
    assert_eq!(fs::read_to_string(root.join("notes.md")).unwrap(), "line1\nline2_edited\nline3\n");

    let (err, _) = call("edit_file", json!({"path": "notes.md", "start_line": 3, "end_line": 3, "new_text": "line3_range"}));
    assert!(!err);
    assert_eq!(fs::read_to_string(root.join("notes.md")).unwrap(), "line1\nline2_edited\nline3_range\n");

    let change_ids: Vec<String> = gateway
        .lock()
        .unwrap()
        .changes
        .iter()
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(change_ids.len(), 3);
    // Revert latest edit (line3_range -> line3), then middle edit (line2_edited -> line2), then created file
    gateway.lock().unwrap().revert_change(&change_ids[0]).unwrap();
    assert_eq!(fs::read_to_string(root.join("notes.md")).unwrap(), "line1\nline2_edited\nline3\n");
    gateway.lock().unwrap().revert_change(&change_ids[1]).unwrap();
    assert_eq!(fs::read_to_string(root.join("notes.md")).unwrap(), "line1\nline2\nline3\n");
    gateway.lock().unwrap().revert_change(&change_ids[2]).unwrap();
    assert!(!root.join("sub/dir/hello.txt").exists());
}


#[test]
fn live_permission_switch_updates_tools_list() {
    let (_temp, root) = temp_workspace();
    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::Approval,
        true,
    ));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let tool_names = || -> Vec<String> {
        let res = init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
        res["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };

    assert!(tool_names().contains(&"request_file_read".to_owned()));
    assert!(!tool_names().contains(&"read_file".to_owned()));

    gateway.lock().unwrap().set_permission(PermissionLevel::AutoRead);
    assert!(tool_names().contains(&"read_file".to_owned()));
    assert!(tool_names().contains(&"request_file_create".to_owned()));
    assert!(!tool_names().contains(&"write_file".to_owned()));

    gateway.lock().unwrap().set_permission(PermissionLevel::DirectReadWrite);
    assert!(tool_names().contains(&"write_file".to_owned()));
    assert!(tool_names().contains(&"edit_file".to_owned()));
}

#[test]
fn builtin_oauth_persists_clients_and_tokens_across_restart_and_honors_revocation() {
    let (temp, root) = temp_workspace();
    let store_path = temp.0.join("app_data").join(OAUTH_STORE_FILE_NAME);
    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::AutoRead,
        true,
    ));
    let base = "https://demo-persist.ts.net";
    let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();

    let (client_id, client_secret, access_token, refresh_token) = {
        let builtin = Arc::new(BuiltinOAuth::load_or_new(store_path.clone()));
        let auth = Arc::clone(&builtin);
        let reg_body = json!({
            "client_name": "Google",
            "redirect_uris": ["https://oauth-redirect.googleusercontent.com/r/demo"],
            "token_endpoint_auth_method": "client_secret_post",
            "scope": "gemini.files"
        })
        .to_string();
        let (head, body) = send_http(
            addr,
            &format!(
                "POST /oauth/register HTTP/1.1\r\nHost: demo-persist.ts.net\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reg_body}",
                reg_body.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 201"));
        let reg: Value = serde_json::from_str(&body).unwrap();
        let cid = reg["client_id"].as_str().unwrap().to_owned();
        let csec = reg["client_secret"].as_str().unwrap().to_owned();

        let verifier = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~";
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        send_http(
            addr,
            &format!(
                "GET /oauth/authorize?client_id={cid}&response_type=code&redirect_uri=https%3A%2F%2Foauth-redirect.googleusercontent.com%2Fr%2Fdemo&code_challenge={challenge}&code_challenge_method=S256 HTTP/1.1\r\nHost: demo-persist.ts.net\r\n\r\n"
            ),
            &gateway,
            &auth,
            Some(base),
        );
        let req_id = builtin.snapshot().0[0].req_id.clone();
        builtin.decide(&req_id, true).unwrap();
        let (head, _) = send_http(
            addr,
            &format!(
                "GET /oauth/authorize/complete?req_id={req_id} HTTP/1.1\r\nHost: demo-persist.ts.net\r\n\r\n"
            ),
            &gateway,
            &auth,
            Some(base),
        );
        let loc = head
            .lines()
            .find_map(|l| l.strip_prefix("Location: "))
            .unwrap()
            .trim();
        let code = Url::parse(loc)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned();
        let form = format!(
            "grant_type=authorization_code&code={code}&client_id={cid}&client_secret={csec}&redirect_uri=https%3A%2F%2Foauth-redirect.googleusercontent.com%2Fr%2Fdemo&code_verifier={verifier}"
        );
        let (_, tok_body) = send_http(
            addr,
            &format!(
                "POST /oauth/token HTTP/1.1\r\nHost: demo-persist.ts.net\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
                form.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        let tok: Value = serde_json::from_str(&tok_body).unwrap();
        (
            cid,
            csec,
            tok["access_token"].as_str().unwrap().to_owned(),
            tok["refresh_token"].as_str().unwrap().to_owned(),
        )
    };

    // Ensure disk store contains no plaintext secrets or tokens
    let disk_text = fs::read_to_string(&store_path).unwrap();
    assert!(!disk_text.contains(&client_secret));
    assert!(!disk_text.contains(&access_token));
    assert!(!disk_text.contains(&refresh_token));
    assert!(disk_text.contains(&client_id));

    // Simulate full app restart by loading a fresh BuiltinOAuth from disk
    let new_access = {
        let reloaded = Arc::new(BuiltinOAuth::load_or_new(store_path.clone()));
        let auth = Arc::clone(&reloaded);

        let init_body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
        let (head, _) = send_http(
            addr,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: demo-persist.ts.net\r\nAuthorization: Bearer {access_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
                init_body.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 200"));

        let ref_form = format!(
            "grant_type=refresh_token&refresh_token={refresh_token}&client_id={client_id}&client_secret={client_secret}"
        );
        let (head, body) = send_http(
            addr,
            &format!(
                "POST /oauth/token HTTP/1.1\r\nHost: demo-persist.ts.net\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{ref_form}",
                ref_form.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 200"));
        let new_at = serde_json::from_str::<Value>(&body).unwrap()["access_token"]
            .as_str()
            .unwrap()
            .to_owned();

        // Revoke client and ensure revocation persists across another restart
        reloaded.revoke_client(&client_id).unwrap();
        new_at
    };

    let third = Arc::new(BuiltinOAuth::load_or_new(store_path));
    let auth = third;
    let init_body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
    let (head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo-persist.ts.net\r\nAuthorization: Bearer {new_access}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
            init_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    assert!(head.starts_with("HTTP/1.1 401"));
}

#[test]
fn hot_workspace_switch_swaps_fs_clears_old_tickets_and_changes_keeps_sessions() {
    let (_temp_a, root_a) = temp_workspace();
    let (_temp_b, root_b) = temp_workspace();
    fs::write(root_a.join("a.txt"), "from workspace A").unwrap();
    fs::write(root_b.join("b.txt"), "from workspace B").unwrap();

    let auth_a = crate::workspace::WorkspaceResolver::active_workspace(&root_a).unwrap();
    let fs_a = FilesystemService::from_authority(auth_a).unwrap();
    let gateway = Mutex::new(Gateway::new(fs_a, PermissionLevel::AutoRead, true));

    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);
    let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();

    let init_body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
    let (head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
            init_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    let session = head
        .lines()
        .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
        .unwrap()
        .trim()
        .to_owned();

    // Read from workspace A and create a pending write ticket + an applied change record in A.
    let read_a_body = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"a.txt"}}}).to_string();
    let (_, body) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{read_a_body}",
            read_a_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    let resp: Value = serde_json::from_str(&body).unwrap();
    assert!(resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("from workspace A"));

    let write_a_body = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"request_file_create","arguments":{"path":"pending.txt","content":"hold"}}}).to_string();
    send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{write_a_body}",
            write_a_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    {
        let mut gw = gateway.lock().unwrap();
        assert_eq!(gw.tickets.len(), 1);
        gw.set_permission(PermissionLevel::DirectReadWrite);
    }
    let direct_a_body = json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"done.txt","content":"saved"}}}).to_string();
    send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{direct_a_body}",
            direct_a_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    assert_eq!(gateway.lock().unwrap().changes.len(), 1);

    // Hot-switch workspace to B.
    let auth_b = crate::workspace::WorkspaceResolver::active_workspace(&root_b).unwrap();
    let fs_b = FilesystemService::from_authority(auth_b).unwrap();
    {
        let mut gw = gateway.lock().unwrap();
        gw.set_workspace(fs_b);
        assert!(gw.tickets.is_empty());
        assert!(gw.changes.is_empty());
    }

    // Reuse the SAME MCP session & bearer token to read b.txt and confirm a.txt is no longer visible.
    let read_b_body = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"b.txt"}}}).to_string();
    let (head, body) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{read_b_body}",
            read_b_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    assert!(head.starts_with("HTTP/1.1 200"));
    let resp: Value = serde_json::from_str(&body).unwrap();
    assert!(resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("from workspace B"));

    let missing_a_body = json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"a.txt"}}}).to_string();
    let (_, body) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{missing_a_body}",
            missing_a_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    let resp: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["result"]["isError"], true);
}


#[test]
fn embedded_tailscale_preferences_persist_without_auth_key() {
    use crate::web_bridge::matrix::{ChannelStartOptions, apply_start_options};
    let options: ChannelStartOptions = serde_json::from_value(json!({
        "tailscale_engine": "embedded",
        "tailscale_hostname": "my-bridge",
        "tailscale_auth_key": "one-use-test-key"
    })).unwrap();
    assert_eq!(options.tailscale_auth_key.as_deref(), Some("one-use-test-key"));
    let mut saved = SavedWebBridgeConfig::default();
    apply_start_options(&mut saved, BridgeChannel::Web, &options).unwrap();
    let wire = serde_json::to_string(&saved).unwrap();
    assert!(!wire.contains("tailscale_auth_key"));
    assert!(!wire.contains("one-use-test-key"));
    let saved = serde_json::from_str::<SavedWebBridgeConfig>(&wire).unwrap();
    assert_eq!(saved.tailscale_engine, TailscaleEngine::Embedded);
    assert_eq!(saved.tailscale_hostname, "my-bridge");
    assert!(ChannelStartOptions::default().tailscale_auth_key.is_none());
}



#[test]
fn stopping_listener_interrupts_incomplete_http_and_releases_port() {
    use std::io::Write;
    use std::time::Instant;

    let (_temp, root) = temp_workspace();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let gateway = Gateway::new(FilesystemService::active_workspace(&root).unwrap(), PermissionLevel::AutoRead, true);
    let slot = ChannelState::default();
    let mut running = start_listener(
        listener, port, root.to_string_lossy().into_owned(), gateway,
        Endpoint::Local { access: loopback::Access::for_test("local-test-token", ""), tunnel: None },
        Arc::clone(&slot.logs), Arc::new(|_| {}),
    ).unwrap();
    running.activate();
    let mut connections = Vec::new();
    for _ in 0..4 {
        let mut client = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        client.write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\n").unwrap();
        connections.push(client);
    }
    std::thread::sleep(Duration::from_millis(100));
    let mut channels = Channels::default();
    channels.get_mut(BridgeChannel::Local).running = Some(running);
    let logs = Arc::clone(&channels.get(BridgeChannel::Local).logs);
    let retired = channels.detach(Some(BridgeChannel::Local));
    assert!(channels.get(BridgeChannel::Local).active().is_none());
    assert!(retired[0].stop.load(Ordering::Acquire));
    let started = Instant::now();
    drop(retired);
    let elapsed = started.elapsed();
    eprintln!("incomplete HTTP shutdown: {elapsed:?}");
    assert!(elapsed < Duration::from_secs(1), "shutdown took {elapsed:?}");
    assert!(!logs.lock().unwrap().iter().any(|entry| entry.message.contains("仍在等待系统调用")), "connection drain budget was exhausted");
    for mut client in connections {
        let mut byte = [0u8; 1];
        let result = std::io::Read::read(&mut client, &mut byte);
        assert!(matches!(result, Ok(0)) || result.as_ref().is_err_and(|e| matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::BrokenPipe)), "{result:?}");
    }
    assert!(std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}


#[cfg(windows)]
#[test]
fn e3_http_reconnect_and_channel_restart_recovers_durable_task() {
    let (_temp, root) = temp_workspace();
    let (_journal_temp, journal) = temp_workspace();
    let token = "e3-local-fixture-token";
    let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
    let python = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("runtime/python/python.exe");
    let preset=PresetCommand{name:"e3-http".into(),command:python.to_string_lossy().into_owned(),
        args:vec!["-B".into(),"-c".into(),
        "import pathlib,sys,time; p=pathlib.Path('runs.txt'); p.open('a').write('run\\n'); sys.stdout.buffer.write(b'X'*700000); sys.stdout.flush(); time.sleep(2); print('END',flush=True)".into()],
        description:String::new()};
    let start=|| {
        let listener=TcpListener::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        let port=listener.local_addr().unwrap().port();
        let mut gateway=Gateway::with_session_store(FilesystemService::active_workspace(&root).unwrap(),
            PermissionLevel::DirectReadWrite,true,Some(journal.join("sessions.json")));
        gateway.set_workspace_root(root.clone());
        gateway.configure_task_archive(journal.join("tasks"),"e3-test-auth".into());
        gateway.set_presets(vec![preset.clone()]);
        let mut running=start_listener(listener,port,root.to_string_lossy().into_owned(),gateway,
            Endpoint::Local{access:loopback::Access::for_test(token,origin),tunnel:None},
            Arc::new(Mutex::new(VecDeque::new())),Arc::new(|_|{})).unwrap();
        running.activate();
        running
    };
    let post=|port:u16,secret:&str,session:Option<&str>,method:&str,params:Value| {
        let mut stream=TcpStream::connect((Ipv4Addr::LOCALHOST,port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let session_header=session.map(|id|format!("Mcp-Session-Id: {id}\r\n")).unwrap_or_default();
        let body=json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        write!(stream,"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {secret}\r\n{session_header}Origin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        let mut wire=String::new();stream.read_to_string(&mut wire).unwrap();
        let (head,body)=wire.split_once("\r\n\r\n").unwrap();(head.to_owned(),body.to_owned())
    };
    let initialize=|port| {
        let (head,_)=post(port,token,None,"initialize",json!({"protocolVersion":"2025-11-25"}));
        assert!(head.starts_with("HTTP/1.1 200"),"{head}");
        head.lines().find_map(|l|l.strip_prefix("Mcp-Session-Id: ")).unwrap().to_owned()
    };
    let call=|port,session:&str,name:&str,args:Value| {
        let (head,body)=post(port,token,Some(session),"tools/call",json!({"name":name,"arguments":args}));
        assert!(head.starts_with("HTTP/1.1 200"),"{head}");
        let value:Value=serde_json::from_str(&body).unwrap();
        assert_eq!(value["result"]["isError"],false,"{value}");
        serde_json::from_str::<Value>(value["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let runtime=start();
    let first=initialize(runtime.port);
    let args=json!({"name":"e3-http","request_key":"reconnect-once","timeout_seconds":7200});
    let task=call(runtime.port,&first,"start_preset_task",args.clone());
    let id=task["task_id"].as_str().unwrap().to_owned();
    // All request sockets close; explicitly use a fresh authenticated session
    // rather than depending on the old session's transport identity.
    let second=initialize(runtime.port);
    assert_ne!(first,second);
    let retry=call(runtime.port,&second,"start_preset_task",args.clone());
    assert_eq!(retry["task_id"],id);
    let deadline=std::time::Instant::now()+Duration::from_secs(12);
    let mut saw_live=false;
    loop {
        let state=call(runtime.port,&second,"get_preset_task",json!({"task_id":id}));
        if state["stdout"]["total_bytes"].as_u64().unwrap()>=700000 && !state["terminal"].as_bool().unwrap() {
            let page=call(runtime.port,&second,"read_preset_output",json!({"task_id":id,"stream":"stdout","offset":0,"limit_bytes":32}));
            assert_eq!(page["output"],"X".repeat(32));
            assert_eq!(page["lost_bytes"],0);
            saw_live=true;
        }
        if state["terminal"]==true {assert_eq!(state["state"],"succeeded","{state}");break;}
        assert!(std::time::Instant::now()<deadline,"task did not finish");
        thread::sleep(Duration::from_millis(100));
    }
    assert!(saw_live,"did not observe live archived output");
    drop(runtime);
    let runtime=start();
    let third=initialize(runtime.port);
    let retry=call(runtime.port,&third,"start_preset_task",args);
    assert_eq!(retry["task_id"],id);
    assert_eq!(retry["state"],"succeeded");
    let page=call(runtime.port,&third,"read_preset_output",json!({"task_id":id,"stream":"stdout","offset":700000}));
    assert_eq!(page["output"].as_str().unwrap().trim(),"END");
    assert_eq!(page["lost_bytes"],0);
    assert_eq!(page["eof"],true);
    assert_eq!(fs::read_to_string(root.join("runs.txt")).unwrap().lines().collect::<Vec<_>>(),vec!["run"]);
    assert!(post(runtime.port,"bad-token",Some(&third),"tools/call",json!({"name":"list_preset_tasks","arguments":{}})).0.starts_with("HTTP/1.1 401"));
    let stop_args=json!({"name":"e3-http","request_key":"stop-once","timeout_seconds":7200});
    let stopped_task=call(runtime.port,&third,"start_preset_task",stop_args.clone());
    let stopped_id=stopped_task["task_id"].as_str().unwrap().to_owned();
    let deadline=std::time::Instant::now()+Duration::from_secs(8);
    loop {
        let state=call(runtime.port,&third,"get_preset_task",json!({"task_id":stopped_id}));
        if state["state"]=="running" && state["stdout"]["total_bytes"].as_u64().unwrap()>=700000 {break;}
        assert!(std::time::Instant::now()<deadline,"second execution did not enter running state");
        thread::sleep(Duration::from_millis(20));
    }
    drop(runtime);
    let runtime=start();
    let fourth=initialize(runtime.port);
    let deadline=std::time::Instant::now()+Duration::from_secs(8);
    loop {
        let list=call(runtime.port,&fourth,"list_preset_tasks",json!({}));
        if let Some(task)=list["tasks"].as_array().unwrap().iter().find(|t|t["task_id"]==stopped_id) {
            assert_eq!(task["state"],"cancelled","{task}");
            break;
        }
        assert!(std::time::Instant::now()<deadline,"cancelled task not recovered: {list}");
        thread::sleep(Duration::from_millis(50));
    }
    let retry=call(runtime.port,&fourth,"start_preset_task",stop_args);
    assert_eq!(retry["task_id"],stopped_id);
    assert_eq!(retry["state"],"cancelled");
    assert_eq!(fs::read_to_string(root.join("runs.txt")).unwrap().lines().collect::<Vec<_>>(),vec!["run","run"]);
    drop(runtime);
}
