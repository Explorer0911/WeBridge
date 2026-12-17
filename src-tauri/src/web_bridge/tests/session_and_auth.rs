use super::*;

#[test]
fn endpoint_credentials_and_task_owners_are_bound_to_their_principals() {
    let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (_temp, root) = temp_workspace();
    let web_gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    ));
    let studio_gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    ));
    let web_auth = Arc::new(BuiltinOAuth::new());
    let studio_auth = Arc::new(BuiltinOAuth::new());
    let web_token = mint_test_token(&web_gateway, &web_auth, "https://web.example.test");
    let studio_token = mint_test_token(&studio_gateway, &studio_auth, "https://studio.example.test");

    let web_init = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}
    }).to_string();
    let (web_head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: web.example.test\r\nAuthorization: Bearer {web_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{web_init}",
            web_init.len()
        ),
        &web_gateway,
        &web_auth,
        Some("https://web.example.test"),
    );
    let web_session = web_head
        .lines()
        .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
        .unwrap()
        .trim();

    let call_body = json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"read_file","arguments":{"path":"nonexistent.txt"}}
    }).to_string();
    let (cross_head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: studio.example.test\r\nAuthorization: Bearer {studio_token}\r\nMcp-Session-Id: {web_session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{call_body}",
            call_body.len()
        ),
        &studio_gateway,
        &studio_auth,
        Some("https://studio.example.test"),
    );
    assert!(cross_head.starts_with("HTTP/1.1 404 Not Found"));
}

#[test]
fn cross_session_check_file_request_and_lru_session_eviction() {
    let (_temp, root) = temp_workspace();
    fs::write(root.join("note.txt"), "hello world\n").unwrap();
    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::Approval,
        true,
    ));
    let auth = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &auth, base);

    let orig_sha = oauth::sha256_hex("hello world\n");     let write_res = init_session_and_call(         &gateway,         &auth,         &token,         base,         "tools/call",         json!({"name":"request_file_replace","arguments":{"path":"note.txt","content":"updated\n","expected_sha256":orig_sha}}),     );
    let req_id = write_res["result"]["content"][0]["text"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v["request_id"].as_str().map(str::to_owned))
        .expect("pending approval request_id");

    let check_other_session = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({"name":"check_file_request","arguments":{"request_id":req_id}}),
    );
    let other_payload: Value = serde_json::from_str(check_other_session["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(other_payload["state"], "pending");
    assert_eq!(other_payload["request_id"], req_id);

    for i in 0..140 {
        let _ = init_session_and_call(
            &gateway,
            &auth,
            &token,
            base,
            "ping",
            json!({}),
        );
        let _ = i;
    }
    let sessions_count = gateway.lock().unwrap().sessions.len();
    assert!(sessions_count <= 128);
}

#[test]
fn persisted_sessions_require_original_owner_and_live_authorization() {
    let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    let temp = TempDir(
        std::env::temp_dir().join(crate::security::random_prefixed_id("gemini-web-sess-")),
    );
    let root = temp.0.join("ws");
    fs::create_dir_all(&root).unwrap();
    let session_store = temp.0.join("app_data").join(WEB_SESSION_STORE);

    let gw1 = Mutex::new(Gateway::with_session_store(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::AutoRead,
        true,
        Some(session_store.clone()),
    ));
    let auth1 = Arc::new(BuiltinOAuth::new());
    let base = "https://persisted.example.test";
    let token_a = mint_test_token(&gw1, &auth1, base);
    let token_b = mint_test_token(&gw1, &auth1, base);

    let init_body = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}
    }).to_string();
    let (head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: persisted.example.test\r\nAuthorization: Bearer {token_a}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
            init_body.len()
        ),
        &gw1,
        &auth1,
        Some(base),
    );
    let session_a = head
        .lines()
        .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
        .unwrap()
        .trim()
        .to_owned();
    drop(gw1);

    let disk_text = fs::read_to_string(&session_store).unwrap();
    assert!(!disk_text.contains(&session_a));
    assert!(disk_text.contains(&oauth::sha256_hex(&session_a)));

    let gw2 = Mutex::new(Gateway::with_session_store(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::AutoRead,
        true,
        Some(session_store.clone()),
    ));
    let list_body = json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string();
    let (ok_head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: persisted.example.test\r\nAuthorization: Bearer {token_a}\r\nMcp-Session-Id: {session_a}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{list_body}",
            list_body.len()
        ),
        &gw2,
        &auth1,
        Some(base),
    );
    assert!(ok_head.starts_with("HTTP/1.1 200 OK"));

    let (cross_head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: persisted.example.test\r\nAuthorization: Bearer {token_b}\r\nMcp-Session-Id: {session_a}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{list_body}",
            list_body.len()
        ),
        &gw2,
        &auth1,
        Some(base),
    );
    assert!(cross_head.starts_with("HTTP/1.1 404 Not Found"));

    let unknown_session = "gb-session-stale-after-eviction";
    let (missing_head, _) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: persisted.example.test\r\nAuthorization: Bearer {token_a}\r\nMcp-Session-Id: {unknown_session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{list_body}",
            list_body.len()
        ),
        &gw2,
        &auth1,
        Some(base),
    );
    assert!(missing_head.starts_with("HTTP/1.1 404 Not Found"));
    let disk_text_after = fs::read_to_string(&session_store).unwrap();
    assert!(!disk_text_after.contains(&oauth::sha256_hex(unknown_session)));
}
