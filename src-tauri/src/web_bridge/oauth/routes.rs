use super::*;

impl BuiltinOAuth {
    pub(crate) fn handle_route(
        &self,
        req: &HttpRequest,
        path: &str,
        query: &str,
        public_base: &str,
        on_new_pending: &dyn Fn(&str),
        on_log: &dyn Fn(&str),
    ) -> Option<HttpReply> {
        if req.method == "GET"
            && (path == "/.well-known/oauth-authorization-server"
                || path == "/.well-known/openid-configuration")
        {
            return Some(HttpReply::json(json!({
                "issuer": public_base,
                "authorization_endpoint": format!("{public_base}/oauth/authorize"),
                "token_endpoint": format!("{public_base}/oauth/token"),
                "registration_endpoint": format!("{public_base}/oauth/register"),
                "scopes_supported": [SCOPE_FILES, SCOPE_MCP],
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic", "none"],
                "authorization_response_iss_parameter_supported": true
            })));
        }

        if req.method == "GET"
            && (path == "/.well-known/oauth-protected-resource"
                || path == "/.well-known/oauth-protected-resource/mcp")
        {
            return Some(HttpReply::json(json!({
                "resource": format!("{public_base}/mcp"),
                "authorization_servers": [public_base],
                "scopes_supported": [SCOPE_FILES, SCOPE_MCP],
                "bearer_methods_supported": ["header"]
            })));
        }

        if path == "/oauth/register" {
            if req.method != "POST" {
                return Some(oauth_error(405, "method_not_allowed", "Method not allowed"));
            }
            return Some(self.handle_register(req, on_log));
        }

        if path == "/oauth/authorize" {
            if req.method != "GET" {
                return Some(oauth_error(405, "method_not_allowed", "Method not allowed"));
            }
            return Some(self.handle_authorize(query, on_new_pending, on_log));
        }

        if path == "/oauth/authorize/status" {
            if req.method != "GET" {
                return Some(oauth_error(405, "method_not_allowed", "Method not allowed"));
            }
            return Some(self.handle_authorize_status(query));
        }

        if path == "/oauth/authorize/complete" {
            if req.method != "GET" {
                return Some(oauth_error(405, "method_not_allowed", "Method not allowed"));
            }
            return Some(self.handle_authorize_complete(query, public_base));
        }

        if path == "/oauth/token" {
            if req.method != "POST" {
                return Some(oauth_error(405, "method_not_allowed", "Method not allowed"));
            }
            return Some(self.handle_token(req, on_log));
        }

        None
    }

    fn handle_register(&self, req: &HttpRequest, on_log: &dyn Fn(&str)) -> HttpReply {
        if req.body.len() > 65_536 {
            return HttpReply::empty("413 Content Too Large");
        }
        let rate_key = rate_key_for_request(req);
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return HttpReply::empty("503 Service Unavailable"),
        };
        if let Err(retry) = guard.register_limiter.consume(&rate_key) {
            return rate_limited_reply(retry, "Too many client registrations");
        }
        let meta: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let Some(raw_uris) = meta["redirect_uris"].as_array() else {
            return oauth_error(
                400,
                "invalid_redirect_uri",
                "At least one valid https or loopback redirect_uri is required",
            );
        };
        let mut redirect_uris = Vec::new();
        let mut redirect_hosts = Vec::new();
        for item in raw_uris {
            let Some(uri) = item.as_str() else {
                return oauth_error(400, "invalid_redirect_uri", "Invalid redirect_uri");
            };
            if !valid_redirect_uri(uri) {
                return oauth_error(
                    400,
                    "invalid_redirect_uri",
                    "Only https or http loopback redirect URIs are allowed",
                );
            }
            if let Ok(parsed) = Url::parse(uri)
                && let Some(host) = parsed.host_str()
            {
                let h = host.to_owned();
                if !redirect_hosts.contains(&h) {
                    redirect_hosts.push(h);
                }
            }
            redirect_uris.push(uri.to_owned());
        }
        if redirect_uris.is_empty() {
            return oauth_error(
                400,
                "invalid_redirect_uri",
                "At least one valid redirect_uri is required",
            );
        }
        let Ok(scope) = parse_supported_scopes(meta["scope"].as_str()) else {
            return oauth_error(
                400,
                "invalid_scope",
                "Supported scopes: gemini.files, mcp",
            );
        };
        let auth_method = AuthMethod::from_str(meta["token_endpoint_auth_method"].as_str());
        let client_name: String = meta["client_name"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(120)
            .collect();
        let client_uri: String = meta["client_uri"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(300)
            .collect();
        let display_name = if !client_name.is_empty() {
            client_name.clone()
        } else {
            redirect_hosts
                .first()
                .cloned()
                .unwrap_or_else(|| "MCP Client".into())
        };
        let client_id = crate::security::random_prefixed_id("gwb_client_");
        let client_secret = if auth_method == AuthMethod::None {
            None
        } else {
            Some(crate::security::random_prefixed_id("gwb_sec_"))
        };
        guard.prune_clients_if_needed();
        guard.clients.insert(
            client_id.clone(),
            OAuthClient {
                name: display_name.clone(),
                client_uri: client_uri.clone(),
                redirect_uris: redirect_uris.clone(),
                redirect_hosts: redirect_hosts.clone(),
                auth_method,
                secret_hash: client_secret.as_deref().map(sha256_hex),
                scope: scope.clone(),
                created_at_ms: now_unix_ms(),
                authorized_at_ms: None,
                last_used_at_ms: None,
                is_static: false,
            },
        );
        self.persist(&mut guard);
        on_log(&format!("OAuth 注册新客户端: {display_name}"));
        let mut out = json!({
            "client_id": client_id,
            "client_id_issued_at": now_unix_secs(),
            "client_secret_expires_at": 0,
            "redirect_uris": redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": auth_method.as_str(),
            "scope": scope
        });
        if !client_name.is_empty() {
            out["client_name"] = json!(client_name);
        }
        if !client_uri.is_empty() {
            out["client_uri"] = json!(client_uri);
        }
        if let Some(secret) = client_secret {
            out["client_secret"] = json!(secret);
        }
        HttpReply::json_status("201 Created", out)
    }

    fn handle_authorize(
        &self,
        query: &str,
        on_new_pending: &dyn Fn(&str),
        on_log: &dyn Fn(&str),
    ) -> HttpReply {
        let params = parse_query_string(query);
        let client_id = query_param(&params, "client_id").unwrap_or("");
        let response_type = query_param(&params, "response_type").unwrap_or("");
        let redirect_uri = query_param(&params, "redirect_uri").unwrap_or("");
        let state = query_param(&params, "state").unwrap_or("");
        let challenge = query_param(&params, "code_challenge").unwrap_or("");
        let method = query_param(&params, "code_challenge_method").unwrap_or("");

        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return HttpReply::empty("503 Service Unavailable"),
        };
        guard.prune();
        let Some(client) = guard.clients.get(client_id) else {
            return oauth_error(400, "invalid_client", "Unknown client_id; register first");
        };
        if response_type != "code" {
            return oauth_error(400, "unsupported_response_type", "Only code is supported");
        }
        if redirect_uri.is_empty()
            || !client
                .redirect_uris
                .iter()
                .any(|u| redirect_uri_matches(u, redirect_uri))
        {
            return oauth_error(400, "invalid_redirect_uri", "redirect_uri mismatch");
        }
        if challenge.is_empty() || method != "S256" {
            return oauth_error(
                400,
                "invalid_request",
                "PKCE with code_challenge_method=S256 is required",
            );
        }
        let requested_scope = query_param(&params, "scope").filter(|s| !s.trim().is_empty());
        let scope = match parse_supported_scopes(requested_scope.or(Some(&client.scope))) {
            Ok(s) => s,
            Err(()) => {
                return oauth_error(400, "invalid_scope", "Supported scopes: gemini.files, mcp");
            }
        };
        let client_name = client.name.clone();
        let client_uri = client.client_uri.clone();
        while guard.pending.len() >= MAX_PENDING_AUTH {
            let oldest = guard
                .pending
                .iter()
                .min_by_key(|(_, p)| p.created_at)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    guard.pending.remove(&k);
                }
                None => break,
            }
        }
        let parsed_redirect = match Url::parse(redirect_uri) {
            Ok(u) => u,
            Err(_) => return oauth_error(400, "invalid_redirect_uri", "Invalid redirect_uri"),
        };
        let redirect_host = parsed_redirect.host_str().unwrap_or_default().to_owned();
        let is_loopback = parsed_redirect.scheme() == "http" && is_loopback_host(&redirect_host);
        let req_id = crate::security::random_prefixed_id("oauth-req-");
        let verify_code = generate_verify_code();
        let created_at = Instant::now();
        let created_at_ms = now_unix_ms();
        let expires_at_ms = created_at_ms.saturating_add(AUTHORIZE_TTL.as_secs() * 1000);
        guard.pending.insert(
            req_id.clone(),
            PendingOAuth {
                verify_code: verify_code.clone(),
                client_id: client_id.to_owned(),
                client_name: client_name.clone(),
                client_uri: client_uri.clone(),
                redirect_uri: redirect_uri.to_owned(),
                redirect_host: redirect_host.clone(),
                is_loopback,
                state: state.to_owned(),
                challenge: challenge.to_owned(),
                scope: scope.clone(),
                status: PendingStatus::Pending,
                created_at,
                created_at_ms,
                expires_at_ms,
                expires_at: created_at + AUTHORIZE_TTL,
            },
        );
        drop(guard);
        on_log(&format!(
            "收到 OAuth 登录授权请求: {client_name} (验证码 {verify_code})"
        ));
        on_new_pending(&req_id);
        render_authorize_html(
            &req_id,
            &verify_code,
            client_id,
            &client_name,
            &client_uri,
            &redirect_host,
            redirect_uri,
            &scope,
            is_loopback,
        )
    }

    fn handle_authorize_status(&self, query: &str) -> HttpReply {
        let params = parse_query_string(query);
        let req_id = query_param(&params, "req_id").unwrap_or("");
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return HttpReply::empty("503 Service Unavailable"),
        };
        guard.prune();
        let status = match guard.pending.get(req_id).map(|p| &p.status) {
            Some(PendingStatus::Pending) => "pending",
            Some(PendingStatus::Approved(_)) => "approved",
            Some(PendingStatus::Denied) => "denied",
            None => "expired",
        };
        HttpReply::json(json!({ "status": status }))
    }

    fn handle_authorize_complete(&self, query: &str, public_base: &str) -> HttpReply {
        let params = parse_query_string(query);
        let req_id = query_param(&params, "req_id").unwrap_or("");
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return HttpReply::empty("503 Service Unavailable"),
        };
        guard.prune();
        match guard.pending.get(req_id).map(|p| &p.status) {
            None => {
                return oauth_error(
                    400,
                    "invalid_request",
                    "Authorization request expired or already completed",
                );
            }
            Some(PendingStatus::Pending) => {
                return oauth_error(
                    409,
                    "authorization_pending",
                    "Waiting for desktop confirmation in WeBridge",
                );
            }
            Some(PendingStatus::Approved(_)) | Some(PendingStatus::Denied) => {}
        }
        let Some(done) = guard.pending.remove(req_id) else {
            return oauth_error(400, "invalid_request", "Missing authorization request");
        };
        let sep = if done.redirect_uri.contains('?') { '&' } else { '?' };
        let mut loc = format!(
            "{}{}iss={}",
            done.redirect_uri,
            sep,
            percent_encode_component(public_base)
        );
        if !done.state.is_empty() {
            loc.push_str("&state=");
            loc.push_str(&percent_encode_component(&done.state));
        }
        match done.status {
            PendingStatus::Approved(code) => {
                loc.push_str("&code=");
                loc.push_str(&percent_encode_component(&code));
            }
            PendingStatus::Denied | PendingStatus::Pending => {
                loc.push_str("&error=access_denied");
            }
        }
        HttpReply::redirect(loc)
    }

    fn handle_token(&self, req: &HttpRequest, on_log: &dyn Fn(&str)) -> HttpReply {
        if req.body.len() > 65_536 {
            return HttpReply::empty("413 Content Too Large");
        }
        let rate_key = rate_key_for_request(req);
        let Ok(body_str) = std::str::from_utf8(&req.body) else {
            return oauth_error(400, "invalid_request", "Invalid UTF-8 body");
        };
        let form = parse_query_string(body_str);
        let mut client_id = query_param(&form, "client_id").unwrap_or("").to_owned();
        let mut client_secret = query_param(&form, "client_secret").unwrap_or("").to_owned();
        if let Ok(Some(auth)) = req.unique_header("Authorization")
            && let Some(b64) = auth.strip_prefix("Basic ")
            && let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64.trim())
            && let Ok(creds) = String::from_utf8(decoded)
            && let Some((id, sec)) = creds.split_once(':')
        {
            if client_id.is_empty() {
                client_id = id.to_owned();
            }
            if client_secret.is_empty() {
                client_secret = sec.to_owned();
            }
        }
        let grant_type = query_param(&form, "grant_type").unwrap_or("authorization_code");

        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return HttpReply::empty("503 Service Unavailable"),
        };
        guard.prune();
        if let Err(retry) = guard.token_fail_limiter.check(&rate_key) {
            return rate_limited_reply(retry, "Too many failed token attempts");
        }
        if let Err(retry) = guard.token_req_limiter.consume(&rate_key) {
            return rate_limited_reply(retry, "Too many token requests");
        }

        let fail_token = |guard: &mut BuiltinState, status: u16, err: &str, desc: &str| {
            on_log(&format!("OAuth 令牌校验/刷新失败 ({status}): {desc}"));
            if let Err(retry) = guard.token_fail_limiter.record(&rate_key) {
                return rate_limited_reply(retry, "Too many failed token attempts");
            }
            oauth_error(status, err, desc)
        };

        if grant_type == "refresh_token" {
            let rt = query_param(&form, "refresh_token").unwrap_or("");
            let rt_hash = if rt.is_empty() {
                String::new()
            } else {
                sha256_hex(rt)
            };
            let Some((rec_client_id, rec_scope)) = guard
                .tokens
                .get(&rt_hash)
                .filter(|r| r.kind == TokenKind::Refresh)
                .map(|r| (r.client_id.clone(), r.scope.clone()))
            else {
                return fail_token(&mut guard, 401, "invalid_grant", "Unknown refresh token");
            };
            if !client_id.is_empty() && client_id != rec_client_id {
                return fail_token(
                    &mut guard,
                    401,
                    "invalid_grant",
                    "Refresh token issued to another client",
                );
            }
            let Some((auth_method, secret_hash)) = guard
                .clients
                .get(&rec_client_id)
                .map(|c| (c.auth_method, c.secret_hash.clone()))
            else {
                return fail_token(&mut guard, 401, "invalid_client", "Unknown client");
            };
            if auth_method != AuthMethod::None {
                let ok = !client_secret.is_empty()
                    && secret_hash
                        .as_deref()
                        .is_some_and(|h| constant_time_eq(&sha256_hex(&client_secret), h));
                if !ok {
                    return fail_token(&mut guard, 401, "invalid_client", "Client secret mismatch");
                }
            }
            let effective_scope = match query_param(&form, "scope").filter(|s| !s.trim().is_empty())
            {
                Some(req_scope) => match parse_supported_scopes(Some(req_scope)) {
                    Ok(parsed)
                        if parsed
                            .split_ascii_whitespace()
                            .all(|s| rec_scope.split_ascii_whitespace().any(|g| g == s)) =>
                    {
                        parsed
                    }
                    _ => {
                        return oauth_error(
                            400,
                            "invalid_scope",
                            "Requested scope exceeds granted scope",
                        );
                    }
                },
                None => rec_scope,
            };
            let payload = if auth_method == AuthMethod::None {
                guard.tokens.remove(&rt_hash);
                guard.mint_tokens(&rec_client_id, None, &effective_scope)
            } else {
                guard.mint_tokens(&rec_client_id, Some(rt), &effective_scope)
            };
            self.persist(&mut guard);
            on_log("已刷新 OAuth 访问令牌");
            return HttpReply::json(payload);
        }

        if grant_type != "authorization_code" {
            return oauth_error(400, "unsupported_grant_type", "Unsupported grant_type");
        }

        let code = query_param(&form, "code").unwrap_or("");
        let rec = if code.is_empty() {
            None
        } else {
            guard.codes.remove(code)
        };
        let Some(rec) = rec.filter(|c| c.expires_at > Instant::now()) else {
            return fail_token(&mut guard, 401, "invalid_grant", "Unknown or expired code");
        };
        if client_id.is_empty() || client_id != rec.client_id {
            return fail_token(
                &mut guard,
                401,
                "invalid_grant",
                "client_id missing or mismatch",
            );
        }
        let redirect_uri = query_param(&form, "redirect_uri").unwrap_or("");
        if redirect_uri.is_empty() || redirect_uri != rec.redirect_uri {
            return fail_token(
                &mut guard,
                401,
                "invalid_grant",
                "redirect_uri missing or mismatch",
            );
        }
        let verifier = query_param(&form, "code_verifier").unwrap_or("");
        let pkce_ok = !verifier.is_empty()
            && verifier.len() <= 256
            && constant_time_eq(&pkce_s256(verifier), &rec.challenge);
        let Some((auth_method, secret_hash, client_name)) = guard
            .clients
            .get(&rec.client_id)
            .map(|c| (c.auth_method, c.secret_hash.clone(), c.name.clone()))
        else {
            return fail_token(&mut guard, 401, "invalid_client", "Unknown client");
        };
        let secret_ok = if auth_method == AuthMethod::None {
            true
        } else {
            !client_secret.is_empty()
                && secret_hash
                    .as_deref()
                    .is_some_and(|h| constant_time_eq(&sha256_hex(&client_secret), h))
        };
        if !pkce_ok || !secret_ok {
            return fail_token(
                &mut guard,
                401,
                "invalid_client",
                "PKCE verifier or client secret mismatch",
            );
        }
        let payload = guard.mint_tokens(&rec.client_id, None, &rec.scope);
        self.persist(&mut guard);
        drop(guard);
        on_log(&format!("已为客户端 {client_name} 签发 OAuth 令牌"));
        HttpReply::json(payload)
    }
}
