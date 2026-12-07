#[cfg(test)]
#[path = "tests"]
mod tests {
    use super::super::{
        CONFIG_FILE_NAME, LOCAL_SESSION_STORE, MAX_LOG_ENTRIES, MAX_RECENT_FOLDERS, PermissionLevel,
        OAUTH_STORE_FILE_NAME, WEB_SESSION_STORE, commands::*, config_and_state::*, gateway,
        gateway::{FileChangeRecord, Gateway, LIMIT, PresetCommand, Preview, validate_presets}, loopback, oauth, oauth::*, tunnel::*,
    };
    use base64::Engine;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::{
        collections::VecDeque,
        fs,
        io::{Read, Write},
        net::{Ipv4Addr, TcpListener, TcpStream},
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Duration,
    };
    use tauri::Url;
    use crate::{
        filesystem::service::FilesystemService,
        mcp::server::read_request,
    };

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_workspace() -> (TempDir, PathBuf) {
        let temp = TempDir(
            std::env::temp_dir().join(crate::security::random_prefixed_id("gemini-web-test-")),
        );
        let root = temp.0.join("authorized");
        fs::create_dir_all(&root).unwrap();
        (temp, root)
    }

    fn send_http(
        addr: std::net::SocketAddr,
        raw_request: &str,
        gateway: &Mutex<Gateway>,
        auth: &BuiltinOAuth,
        public_base: Option<&str>,
    ) -> (String, String) {
        let _ = addr;
        send_http_with_control(raw_request, gateway, auth, public_base, None, &|_| {}, &AtomicBool::new(false))
    }

    fn send_http_with_control(
        raw_request: &str,
        gateway: &Mutex<Gateway>,
        auth: &BuiltinOAuth,
        public_base: Option<&str>,
        local: Option<&loopback::Access>,
        on_log: &dyn Fn(&str),
        stopping: &AtomicBool,
    ) -> (String, String) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let actual_addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(actual_addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let raw_request = raw_request.replace("Host: loopback.test\r\n", &format!("Host: {actual_addr}\r\n"));
        client.write_all(raw_request.as_bytes()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let req = read_request(&mut peer).unwrap();
        let noop = |_: &str| {};
        let relay_cmd = |msg: &str, _: CommandDetails| on_log(msg);
        let reply = handle_request(
            req,
            gateway,
            Some(auth),
            actual_addr.port(),
            public_base,
            local,
            &noop,
            &noop,
            on_log,
            &relay_cmd,
            stopping,
        );
        reply.send(&mut peer).unwrap();
        drop(peer);
        let mut wire = String::new();
        client.read_to_string(&mut wire).unwrap();
        let (head, body) = wire.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }

    #[test]
    fn loopback_preflight_requires_exact_origin_and_mcp_requests_require_a_token() {
        let (_temp, root) = temp_workspace();
        let file = root.join("demo.rs");
        let original = "pub fn demo() {}\n";
        fs::write(&file, original).unwrap();
        let gateway = Mutex::new(Gateway::new(
            FilesystemService::active_workspace(&root).unwrap(),
            PermissionLevel::AutoRead,
            true,
        ));
        let auth = BuiltinOAuth::new();
        let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
        let local = loopback::Access::for_test("local-test-token", origin);
        let stopping = AtomicBool::new(false);
        let logs = Mutex::new(Vec::new());
        let log = |message: &str| logs.lock().unwrap().push(message.to_owned());
        let send = |req: &str, local| {
            send_http_with_control(req, &gateway, &auth, None, local, &log, &stopping)
        };
        let preflight = |origin: &str| {
            format!(
                "OPTIONS /mcp HTTP/1.1\r\nHost: loopback.test\r\nOrigin: {origin}\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: authorization, content-type, mcp-session-id, Last-Event-ID, cache-control\r\nAccess-Control-Request-Private-Network: true\r\n\r\n"
            )
        };
        let (head, _) = send(&preflight(origin), Some(&local));
        assert!(head.starts_with("HTTP/1.1 204"));
        assert!(head.contains(&format!("Access-Control-Allow-Origin: {origin}")));
        assert!(head.contains("Access-Control-Expose-Headers: Mcp-Session-Id"));
        assert!(head.contains("Access-Control-Allow-Private-Network: true"));
        assert!(head.contains("last-event-id, cache-control"));
        let rejected = preflight(origin).replace("Last-Event-ID", "x-unsupported");
        let (head, _) = send(&rejected, Some(&local));
        assert!(head.starts_with("HTTP/1.1 403"));
        assert!(logs.lock().unwrap().iter().any(|entry| {
            entry.contains("CORS 预检拒绝") && entry.contains("x-unsupported")
        }));
        let (head, _) = send(
            &preflight("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            Some(&local),
        );
        assert!(head.starts_with("HTTP/1.1 403"));
        assert!(logs.lock().unwrap().iter().any(|entry| {
            entry.contains("CORS 拒绝")
                && entry.contains("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        }));
        let (head, _) = send(&preflight(origin), None);
        assert!(head.starts_with("HTTP/1.1 403"));
        assert!(!head.contains("Access-Control-Allow-Origin"));

        let post = |path: &str, bearer: &str, body: Value| {
            let body = body.to_string();
            format!(
                "POST {path} HTTP/1.1\r\nHost: loopback.test\r\nOrigin: https://aistudio.google.com\r\n{bearer}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len(),
            )
        };
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}});
        let (head, _) = send(&post("/mcp", "", init.clone()), Some(&local));
        assert!(head.starts_with("HTTP/1.1 401"));
        let (head, _) = send(&post("/mcp/local-test-token", "", init), Some(&local));
        assert!(head.starts_with("HTTP/1.1 200"));
        let session = head
            .lines()
            .find_map(|line| line.strip_prefix("Mcp-Session-Id: "))
            .unwrap();
        let headers =
            format!("Authorization: Bearer local-test-token\r\nMcp-Session-Id: {session}\r\n");
        let (head, body) = send(
            &post(
                "/mcp",
                &headers,
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
            ),
            Some(&local),
        );
        assert!(head.starts_with("HTTP/1.1 200"));
        assert!(body.contains("read_files"));
        assert!(
            logs.lock()
                .unwrap()
                .iter()
                .any(|entry| entry == "建立新的 MCP 会话")
        );

        let call = |name: &str, arguments: Value| {
            let (head, body) = send(
                &post(
                    "/mcp",
                    &headers,
                    json!({
                        "jsonrpc":"2.0", "id":3, "method":"tools/call",
                        "params":{"name":name, "arguments":arguments}
                    }),
                ),
                Some(&local),
            );
            assert!(head.starts_with("HTTP/1.1 200"));
            serde_json::from_str::<Value>(&body).unwrap()["result"].clone()
        };
        let read = call("read_files", json!({"paths":["demo.rs"]}));
        assert_eq!(read["isError"], false);
        assert!(
            read["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("pub fn demo()")
        );
        let outline = call("file_outline", json!({"path":"demo.rs"}));
        assert_eq!(outline["isError"], false);
        assert!(
            outline["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("pub fn demo()")
        );

        let edit = json!({"path":"demo.rs", "old_text":"fn demo", "new_text":"fn updated"});
        assert_eq!(call("edit_file", edit.clone())["isError"], true);
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        gateway
            .lock()
            .unwrap()
            .set_permission(PermissionLevel::DirectReadWrite);
        assert_eq!(call("edit_file", edit)["isError"], false);
        assert_eq!(fs::read_to_string(&file).unwrap(), "pub fn updated() {}\n");
        let mut gateway = gateway.lock().unwrap();
        let change_id = gateway.changes[0].id.clone();
        gateway.revert_change(&change_id).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }

    #[test]
    fn approvals_over_http_create_read_and_replace_chinese_text() {
        let (temp, root) = temp_workspace();
        fs::write(temp.0.join("outside.txt"), "secret").unwrap();
        let gateway = Mutex::new(Gateway::new(
            FilesystemService::active_workspace(&root).unwrap(),
            PermissionLevel::Approval,
            true,
        ));
        let auth = Arc::new(BuiltinOAuth::new());
        let base = "https://demo.trycloudflare.com";
        let owner_token = mint_test_token(&gateway, &auth, base);
        let other_token = mint_test_token(&gateway, &auth, base);
        let addr = "127.0.0.1:0".parse().unwrap();

        let exchange = |bearer: &str, session: &str, method: &str, params: Value| {
            let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
            let session_header = if session.is_empty() {
                String::new()
            } else {
                format!("Mcp-Session-Id: {session}\r\n")
            };
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nContent-Type: application/json\r\nAuthorization: Bearer {bearer}\r\n{session_header}Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let (head, body) = send_http(addr, &request, &gateway, &auth, Some(base));
            (
                head.to_owned(),
                serde_json::from_str::<Value>(&body).unwrap_or(Value::Null),
            )
        };

        assert!(
            exchange("denied", "", "initialize", json!({}))
                .0
                .starts_with("HTTP/1.1 401")
        );
        let (head, _) = exchange(
            &owner_token,
            "",
            "initialize",
            json!({"protocolVersion":"2025-11-25"}),
        );
        let session = head
            .lines()
            .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
            .unwrap()
            .trim();
        assert!(
            exchange(&other_token, session, "tools/list", json!({}))
                .0
                .starts_with("HTTP/1.1 404")
        );
        assert_eq!(
            exchange(&owner_token, session, "tools/list", json!({})).1["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            6
        );
        let call = |name, arguments| {
            exchange(
                &owner_token,
                session,
                "tools/call",
                json!({"name":name,"arguments":arguments}),
            )
            .1["result"]
                .clone()
        };
        let unpack = |v: Value| {
            serde_json::from_str::<Value>(v["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        assert_eq!(
            call("request_file_read", json!({"path":"../outside.txt"}))["isError"],
            true
        );
        assert_eq!(call("command", json!({"path":"test.txt"}))["isError"], true);
        let result = unpack(call(
            "request_file_create",
            json!({"path":"test.txt","content":"第一版"}),
        ));
        let key = result["request_id"].as_str().unwrap();
        assert!(!root.join("test.txt").exists());
        gateway.lock().unwrap().review(key, true).unwrap();
        assert_eq!(fs::read_to_string(root.join("test.txt")).unwrap(), "第一版");
        let result = unpack(call("request_file_read", json!({"path":"test.txt"})));
        let key = result["request_id"].as_str().unwrap();
        let check = |key| unpack(call("check_file_request", json!({"request_id":key})));
        assert!(check(key).get("content").is_none());
        gateway.lock().unwrap().review(key, true).unwrap();
        let result = check(key);
        assert_eq!(result["content"], "第一版");
        let change = unpack(call(
            "request_file_replace",
            json!({"path":"test.txt","content":"第二版","expected_sha256":result["sha256"]}),
        ));
        let key = change["request_id"].as_str().unwrap();
        gateway.lock().unwrap().review(key, true).unwrap();
        assert_eq!(check(key)["state"], "applied");
        let change = unpack(call(
            "request_file_replace",
            json!({"path":"test.txt","content":"不应覆盖","expected_sha256":oauth::sha256_hex("第二版")}),
        ));
        let key = change["request_id"].as_str().unwrap();
        fs::write(root.join("test.txt"), "用户在审批期间修改").unwrap();
        gateway.lock().unwrap().review(key, true).unwrap();
        assert_eq!(check(key)["state"], "failed");
        assert_eq!(
            fs::read_to_string(root.join("test.txt")).unwrap(),
            "用户在审批期间修改"
        );
    }

    #[test]
    fn builtin_oauth_full_pkce_flow_refresh_revocation_and_static_client() {
        let (_temp, root) = temp_workspace();
        let gateway = Mutex::new(Gateway::new(
            FilesystemService::active_workspace(&root).unwrap(),
            PermissionLevel::Approval,
            true,
        ));
        let builtin = Arc::new(BuiltinOAuth::new());
        let auth = Arc::clone(&builtin);
        let base = "https://demo-tunnel.trycloudflare.com";
        let dummy_addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();

        // 1. Metadata discovery
        let (head, body) = send_http(
            dummy_addr,
            "GET /.well-known/oauth-protected-resource/mcp HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\n\r\n",
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 200"));
        let prm: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(prm["resource"], format!("{base}/mcp"));
        assert_eq!(prm["authorization_servers"][0], base);

        let (_, body) = send_http(
            dummy_addr,
            "GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\n\r\n",
            &gateway,
            &auth,
            Some(base),
        );
        let as_meta: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(as_meta["issuer"], base);
        assert_eq!(as_meta["code_challenge_methods_supported"][0], "S256");

        // 2. Dynamic Client Registration
        let reg_body = json!({
            "client_name": "Gemini Web",
            "redirect_uris": ["https://gemini.google.com/oauth/callback"],
            "token_endpoint_auth_method": "client_secret_post",
            "scope": "gemini.files"
        })
        .to_string();
        let (head, body) = send_http(
            dummy_addr,
            &format!(
                "POST /oauth/register HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reg_body}",
                reg_body.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 201"));
        let reg: Value = serde_json::from_str(&body).unwrap();
        let client_id = reg["client_id"].as_str().unwrap().to_owned();
        let client_secret = reg["client_secret"].as_str().unwrap().to_owned();

        // 3. Authorization GET -> pending popup -> desktop decide(true) -> complete 302
        let verifier = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~";
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        let auth_req = format!(
            "GET /oauth/authorize?client_id={client_id}&response_type=code&redirect_uri=https%3A%2F%2Fgemini.google.com%2Foauth%2Fcallback&state=st123&code_challenge={challenge}&code_challenge_method=S256&scope=gemini.files HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nOrigin: https://gemini.google.com\r\n\r\n"
        );
        let (head, body) = send_http(dummy_addr, &auth_req, &gateway, &auth, Some(base));
        assert!(head.starts_with("HTTP/1.1 200"));
        assert!(body.contains("Gemini Web"));

        let (pending, _) = builtin.snapshot();
        assert_eq!(pending.len(), 1);
        let req_id = pending[0].req_id.clone();

        let (_, status_body) = send_http(
            dummy_addr,
            &format!(
                "GET /oauth/authorize/status?req_id={req_id} HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\n\r\n"
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert_eq!(
            serde_json::from_str::<Value>(&status_body).unwrap()["status"],
            "pending"
        );

        builtin.decide(&req_id, true).unwrap();

        let (head, _) = send_http(
            dummy_addr,
            &format!(
                "GET /oauth/authorize/complete?req_id={req_id} HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\n\r\n"
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 302"));
        let location = head
            .lines()
            .find_map(|l| l.strip_prefix("Location: "))
            .unwrap()
            .trim();
        let parsed_loc = Url::parse(location).unwrap();
        let code = parsed_loc
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned();
        assert_eq!(
            parsed_loc
                .query_pairs()
                .find(|(k, _)| k == "state")
                .unwrap()
                .1,
            "st123"
        );

        // 4. Token exchange (wrong PKCE fails, valid PKCE succeeds)
        let bad_form = format!(
            "grant_type=authorization_code&code={code}&client_id={client_id}&client_secret={client_secret}&redirect_uri=https%3A%2F%2Fgemini.google.com%2Foauth%2Fcallback&code_verifier=wrongverifier"
        );
        let (head, _) = send_http(
            dummy_addr,
            &format!(
                "POST /oauth/token HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{bad_form}",
                bad_form.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 401"));

        // Code is single-use, so get a fresh code via static client flow or re-authorize:
        let auth_req2 = format!(
            "GET /oauth/authorize?client_id={client_id}&response_type=code&redirect_uri=https%3A%2F%2Fgemini.google.com%2Foauth%2Fcallback&state=st2&code_challenge={challenge}&code_challenge_method=S256 HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\n\r\n"
        );
        send_http(dummy_addr, &auth_req2, &gateway, &auth, Some(base));
        let req_id2 = builtin.snapshot().0[0].req_id.clone();
        builtin.decide(&req_id2, true).unwrap();
        let (head2, _) = send_http(
            dummy_addr,
            &format!(
                "GET /oauth/authorize/complete?req_id={req_id2} HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\n\r\n"
            ),
            &gateway,
            &auth,
            Some(base),
        );
        let loc2 = head2
            .lines()
            .find_map(|l| l.strip_prefix("Location: "))
            .unwrap()
            .trim();
        let code2 = Url::parse(loc2)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned();

        let ok_form = format!(
            "grant_type=authorization_code&code={code2}&client_id={client_id}&client_secret={client_secret}&redirect_uri=https%3A%2F%2Fgemini.google.com%2Foauth%2Fcallback&code_verifier={verifier}"
        );
        let (head, body) = send_http(
            dummy_addr,
            &format!(
                "POST /oauth/token HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{ok_form}",
                ok_form.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 200"));
        let tok: Value = serde_json::from_str(&body).unwrap();
        let access_token = tok["access_token"].as_str().unwrap().to_owned();
        let refresh_token = tok["refresh_token"].as_str().unwrap().to_owned();

        // 5. Call /mcp with Bearer token
        let init_body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
        let (head, _) = send_http(
            dummy_addr,
            &format!(
                "POST /mcp?foo=bar HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nAuthorization: Bearer {access_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
                init_body.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 200"));

        // 6. Refresh token works
        let ref_form = format!(
            "grant_type=refresh_token&refresh_token={refresh_token}&client_id={client_id}&client_secret={client_secret}"
        );
        let (head, body) = send_http(
            dummy_addr,
            &format!(
                "POST /oauth/token HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{ref_form}",
                ref_form.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 200"));
        let tok2: Value = serde_json::from_str(&body).unwrap();
        let access_token2 = tok2["access_token"].as_str().unwrap().to_owned();

        // 7. Revoke client invalidates access token
        builtin.revoke_client(&client_id).unwrap();
        let (head, _) = send_http(
            dummy_addr,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: demo-tunnel.trycloudflare.com\r\nAuthorization: Bearer {access_token2}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
                init_body.len()
            ),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 401"));

        // 8. Static client creation
        let static_creds = builtin
            .create_static_client("Manual Gemini", "https://gemini.google.com/callback")
            .unwrap();
        assert!(static_creds.client_id.starts_with("gwb_static_"));
        assert!(static_creds.client_secret.starts_with("gwb_sec_"));
    }

    #[test]
    fn gateway_protocol_secret_guard_and_list_workspace_files() {
        let (_temp, root) = temp_workspace();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join("src/main.ts"), "console.log('hi');").unwrap();
        fs::write(root.join(".env"), "SECRET=1").unwrap();
        fs::write(root.join("credentials.json"), "{}").unwrap();
        fs::write(root.join("server.pem"), "key").unwrap();
        fs::write(root.join("node_modules/pkg/index.js"), "x").unwrap();

        let gateway = Mutex::new(Gateway::new(
            FilesystemService::active_workspace(&root).unwrap(),
            PermissionLevel::Approval,
            true,
        ));
        let builtin = Arc::new(BuiltinOAuth::new());
        let static_creds = builtin
            .create_static_client("Test", "https://example.com/cb")
            .unwrap();
        // Mint an access token directly via helper by authorizing a dummy request:
        let verifier = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~";
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        let auth = Arc::clone(&builtin);
        let dummy_addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let base = "https://demo.trycloudflare.com";
        send_http(
            dummy_addr,
            &format!(
                "GET /oauth/authorize?client_id={}&response_type=code&redirect_uri=https%3A%2F%2Fexample.com%2Fcb&code_challenge={challenge}&code_challenge_method=S256 HTTP/1.1\r\nHost: demo.trycloudflare.com\r\n\r\n",
                static_creds.client_id
            ),
            &gateway,
            &auth,
            Some(base),
        );
        let req_id = builtin.snapshot().0[0].req_id.clone();
        builtin.decide(&req_id, true).unwrap();
        let (head, _) = send_http(
            dummy_addr,
            &format!("GET /oauth/authorize/complete?req_id={req_id} HTTP/1.1\r\nHost: demo.trycloudflare.com\r\n\r\n"),
            &gateway,
            &auth,
            Some(base),
        );
        let loc = head.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().trim();
        let code = Url::parse(loc).unwrap().query_pairs().find(|(k, _)| k == "code").unwrap().1.into_owned();
        let form = format!(
            "grant_type=authorization_code&code={code}&client_id={}&client_secret={}&redirect_uri=https%3A%2F%2Fexample.com%2Fcb&code_verifier={verifier}",
            static_creds.client_id, static_creds.client_secret
        );
        let (_, tok_body) = send_http(
            dummy_addr,
            &format!("POST /oauth/token HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}", form.len()),
            &gateway,
            &auth,
            Some(base),
        );
        let token = serde_json::from_str::<Value>(&tok_body).unwrap()["access_token"].as_str().unwrap().to_owned();

        // Origin rejected on /mcp
        let (head, _) = send_http(
            dummy_addr,
            &format!("GET /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\n\r\n"),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 403"));

        // GET /mcp -> 405 Allow: POST, DELETE
        let (head, _) = send_http(
            dummy_addr,
            &format!("GET /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\n\r\n"),
            &gateway,
            &auth,
            Some(base),
        );
        assert!(head.starts_with("HTTP/1.1 405"));
        assert!(head.contains("Allow: POST, DELETE"));

        // Initialize session & call list_workspace_files + Secret Guard checks
        let init_body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
        let (head, _) = send_http(
            dummy_addr,
            &format!("POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}", init_body.len()),
            &gateway,
            &auth,
            Some(base),
        );
        let session = head.lines().find_map(|l| l.strip_prefix("Mcp-Session-Id: ")).unwrap().trim();

        let list_body = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_workspace_files","arguments":{}}}).to_string();
        let (_, body) = send_http(
            dummy_addr,
            &format!("POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{list_body}", list_body.len()),
            &gateway,
            &auth,
            Some(base),
        );
        let res_text = serde_json::from_str::<Value>(&body).unwrap()["result"]["content"][0]["text"].as_str().unwrap().to_owned();
        let listed: Value = serde_json::from_str(&res_text).unwrap();
        let paths: Vec<&str> = listed["entries"].as_array().unwrap().iter().filter_map(|e| e["path"].as_str()).collect();
        assert!(paths.contains(&"src/main.ts"));
        assert!(!paths.iter().any(|p| p.contains(".env") || p.contains("credentials.json") || p.contains("server.pem") || p.contains("node_modules")));

        for secret in [".env", "credentials.json", "server.pem"] {
            let read_body = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"request_file_read","arguments":{"path":secret}}}).to_string();
            let (_, body) = send_http(
                dummy_addr,
                &format!("POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{read_body}", read_body.len()),
                &gateway,
                &auth,
                Some(base),
            );
            assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["result"]["isError"], true);
        }
    }

    #[test]
    fn tunnel_modes_migrate_and_local_mode_has_no_public_url() {
        for legacy in ["cloudflare", "external"] {
            let mode = serde_json::from_value::<TunnelMode>(json!(legacy)).unwrap();
            assert_eq!(mode, TunnelMode::Tailscale);
        }
        let mode = serde_json::from_value::<TunnelMode>(json!("local")).unwrap();
        assert_eq!(mode, TunnelMode::Local);
        let snapshot = TunnelSnapshot::local();
        assert_eq!(snapshot.mode, TunnelMode::Local);
        assert_eq!(snapshot.state, "local");
        assert!(snapshot.public_base_url.is_none());
    }

    #[test]
    fn status_json_contract_matches_frontend_camel_case_keys() {
        let status = Status {
            web_running: true,
            local_running: true,
            deepseek_running: false,
            local_folder: r"D:\work\local".into(),
            local_permission_level: PermissionLevel::Approval,
            local_shell_enabled: false,
            local_shell_auto_approve: false,
            local_auto_start: false,
            local_logs: Vec::new(),
            local_recent_changes: Vec::new(),
            local_pending: Vec::new(),
            local_preset_tasks: Vec::new(),
            deepseek_folder: String::new(),
            deepseek_permission_level: PermissionLevel::default(),
            deepseek_shell_enabled: true,
            deepseek_shell_auto_approve: false,
            deepseek_auto_start: false,
            deepseek_logs: Vec::new(),
            deepseek_recent_changes: Vec::new(),
            deepseek_pending: Vec::new(),
            deepseek_preset_tasks: Vec::new(),
            port: 12345,
            folder: r"D:\work\demo".into(),
            recent_folders: vec![r"D:\work\demo".into()],
            remember_folders: false,
            permission_level: PermissionLevel::DirectReadWrite,
            shell_enabled: true,
            shell_auto_approve: false,
            allow_list_files: true,
            auto_start: true,
            presets: vec![PresetCommand {
                name: "test".into(),
                command: "cargo".into(),
                args: vec!["test".into()],
                description: "Run tests".into(),
            }],
            tailscale_engine: TailscaleEngine::Embedded,
            tunnel: TunnelSnapshot {
                mode: TunnelMode::Tailscale,
                state: "ready".into(),
                public_base_url: Some("https://demo.ts.net".into()),
                auth_url: None,
                detail: Some("Tailscale Funnel 已就绪".into()),
                severity: None,
            },
            mcp_url: Some("https://demo.ts.net/mcp".into()),
            local_mcp_url: Some("http://127.0.0.1:38450/mcp".into()),
            deepseek_mcp_url: None,
            preset_tasks: Vec::new(),
            pending_oauth: vec![PendingOAuthPreview {
                req_id: "req-1".into(),
                verify_code: "ABC-234".into(),
                client_id: "client-1".into(),
                client_name: "Gemini".into(),
                client_uri: String::new(),
                redirect_host: "gemini.google.com".into(),
                redirect_uri: "https://gemini.google.com/cb".into(),
                scope: "gemini.files".into(),
                is_loopback: false,
                created_at_ms: 1000,
                expires_at_ms: 2000,
            }],
            approved_clients: vec![ApprovedClientSummary {
                id: "client-1".into(),
                name: "Gemini".into(),
                client_uri: String::new(),
                redirect_hosts: vec!["gemini.google.com".into()],
                scope: "gemini.files".into(),
                authorized_at_ms: 1000,
                last_used_at_ms: Some(1500),
                access_expires_at_ms: Some(9000),
                has_refresh_token: true,
                is_static: false,
            }],
            pending: vec![Preview {
                id: "gb-file-1".into(),
                action: "replace",
                path: "notes.txt".into(),
                before: Some("a".into()),
                after: Some("b".into()),
                created_at_ms: 1000,
                expires_at_ms: 2000,
            }],
            recent_changes: vec![FileChangeRecord {
                id: "gb-chg-1".into(),
                action: "edit",
                path: "notes.txt".into(),
                before: Some("a".into()),
                after: "b".into(),
                after_sha256: oauth::sha256_hex("b"),
                created_at_ms: 1000,
                reverted: false,
            }],
            logs: vec![LogEntry {
                ts_ms: 1000,
                message: "ready".into(),
            }],
        };

        let val = serde_json::to_value(&status).unwrap();
        let obj = val.as_object().unwrap();
        for key in [
            "port",
            "folder",
            "recentFolders",
            "rememberFolders",
            "permissionLevel",
            "shellEnabled",
            "localShellEnabled",
            "deepseekShellEnabled",
            "deepseekShellAutoApprove",
            "shellAutoApprove",
            "allowListFiles",
            "autoStart",
            "presets",
            "tunnel",
            "tailscaleEngine",
            "mcpUrl",
            "localMcpUrl",
            "presetTasks",
            "webRunning",
            "localRunning",
            "localFolder",
            "localPermissionLevel",
            "localShellAutoApprove",
            "localAutoStart",
            "localLogs",
            "localRecentChanges",
            "localPending",
            "localPresetTasks",
            "pendingOAuth",
            "approvedClients",
            "pending",
            "recentChanges",
            "logs",
        ] {
            assert!(obj.contains_key(key), "missing Status key {key}");
        }
        assert!(!obj.contains_key("pendingOauth"));
        assert_eq!(val["shellEnabled"], true);
        assert_eq!(val["localShellEnabled"], false);
        assert_eq!(val["deepseekShellEnabled"], true);
        assert_eq!(val["permissionLevel"], "directReadWrite");
        assert_eq!(val["rememberFolders"], false);
        assert!(val["tunnel"].get("publicBaseUrl").is_some());
        assert!(val["pendingOAuth"][0].get("verifyCode").is_some());
        assert!(val["approvedClients"][0].get("redirectHosts").is_some());
        assert!(val["pending"][0].get("expiresAtMs").is_some());
        assert!(val["recentChanges"][0].get("afterSha256").is_some());
        assert!(val["logs"][0].get("tsMs").is_some());
    }

    fn init_session_and_call(
        gateway: &Mutex<Gateway>,
        auth: &BuiltinOAuth,
        token: &str,
        base: &str,
        method: &str,
        params: Value,
    ) -> Value {
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let init_body = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
        let (head, _) = send_http(
            addr,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
                init_body.len()
            ),
            gateway,
            auth,
            Some(base),
        );
        let session = head
            .lines()
            .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
            .unwrap()
            .trim();
        let call_body = json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}).to_string();
        let (_, body) = send_http(
            addr,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{call_body}",
                call_body.len()
            ),
            gateway,
            auth,
            Some(base),
        );
        serde_json::from_str(&body).unwrap()
    }

    fn mint_test_token(gateway: &Mutex<Gateway>, builtin: &Arc<BuiltinOAuth>, base: &str) -> String {
        let auth = Arc::clone(builtin);
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let host = Url::parse(base).unwrap().host_str().unwrap().to_owned();
        let static_creds = builtin.create_static_client("Test", "https://example.com/cb").unwrap();
        let verifier = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~";
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let auth_req = format!("GET /oauth/authorize?client_id={}&response_type=code&redirect_uri=https%3A%2F%2Fexample.com%2Fcb&code_challenge={challenge}&code_challenge_method=S256 HTTP/1.1\r\nHost: {host}\r\n\r\n", static_creds.client_id);
        send_http(addr, &auth_req, gateway, &auth, Some(base));
        let req_id = builtin.snapshot().0.last().unwrap().req_id.clone();
        builtin.decide(&req_id, true).unwrap();
        let complete_req = format!("GET /oauth/authorize/complete?req_id={req_id} HTTP/1.1\r\nHost: {host}\r\n\r\n");
        let (head, _) = send_http(addr, &complete_req, gateway, &auth, Some(base));
        let loc = head.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().trim();
        let code = Url::parse(loc).unwrap().query_pairs().find(|(k, _)| k == "code").unwrap().1.into_owned();
        let form = format!("grant_type=authorization_code&code={code}&client_id={}&client_secret={}&redirect_uri=https%3A%2F%2Fexample.com%2Fcb&code_verifier={verifier}", static_creds.client_id, static_creds.client_secret);
        let tok_req = format!("POST /oauth/token HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}", form.len());
        let (_, tok_body) = send_http(addr, &tok_req, gateway, &auth, Some(base));
        serde_json::from_str::<Value>(&tok_body).unwrap()["access_token"].as_str().unwrap().to_owned()
    }
    mod config_workspace_and_tools;
    mod isolation_and_sessions;
    mod session_and_auth;
    mod powershell_and_startup;
}
