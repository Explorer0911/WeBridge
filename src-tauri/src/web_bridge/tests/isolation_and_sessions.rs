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
            auth,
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
        },
        LOCAL_SESSION_STORE,
        PermissionLevel::AutoRead,
    );
    let mut channels = Channels { web, local, deepseek: ChannelState::default() };
    let (web, local) = (&mut channels.web, &channels.local);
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
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n{session_header}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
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
    let web_session = initialize(web_port, &web_token);
    let local_session = initialize(local_port, local_token);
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
    for slot in [&*web, local] {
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
    let local_task = start_task(local_call("start_preset_task", task_args));
    assert_ne!(web_task, local_task);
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
    web_call("request_file_read", json!({"path":"web.txt"}));
    local_call("request_file_read", json!({"path":"studio.txt"}));
    let web_activity = gateway_activity(web.active()).unwrap();
    let local_activity = gateway_activity(local.active()).unwrap();
    assert_eq!(web_activity.pending.len(), 1);
    assert_eq!(local_activity.pending.len(), 1);
    assert_eq!(web_activity.pending[0].path, "web.txt");
    assert_eq!(local_activity.pending[0].path, "studio.txt");
    assert_eq!(web_activity.recent_changes[0].path, "web.txt");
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
        (&*web, "web.txt", "studio.txt"),
        (local, "studio.txt", "web.txt"),
    ] {
        let logs = slot.log_snapshot().unwrap();
        assert!(logs.iter().any(|log| log.message.starts_with("直接编辑文件") && log.message.contains(own)));
        assert!(logs.iter().all(|log| !log.message.contains(other)));
    }

    let next_folder = next_root.to_str().unwrap();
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
    assert!(channels.web.active().is_none());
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
    let local_runtime = channels.local.require_active().unwrap();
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
    let config: StartConfig = serde_json::from_value(json!({
        "folder": r"D:\work\demo",
        "tailscaleEngine": "embedded",
        "tailscaleHostname": "my-bridge",
        "tailscaleAuthKey": "one-use-test-key"
    })).unwrap();
    assert_eq!(config.tailscale_auth_key.as_deref(), Some("one-use-test-key"));
    let mut saved = SavedWebBridgeConfig::default();
    config.apply_shared_settings(&mut saved);
    saved.tailscale_engine = config.tailscale_engine;
    saved.tailscale_hostname = config.tailscale_hostname.clone();
    let wire = serde_json::to_string(&saved).unwrap();
    assert!(!wire.contains("tailscaleAuthKey"));
    assert!(!wire.contains("one-use-test-key"));
    let saved = serde_json::from_str::<SavedWebBridgeConfig>(&wire).unwrap();
    let restored = StartConfig::from_saved(&saved);
    assert_eq!(restored.tailscale_engine, TailscaleEngine::Embedded);
    assert_eq!(restored.tailscale_hostname, "my-bridge");
    assert!(restored.tailscale_auth_key.is_none());
}

