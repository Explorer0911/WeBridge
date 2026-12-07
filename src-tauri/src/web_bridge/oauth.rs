use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::Url;

use crate::mcp::server::HttpRequest;

use super::HttpReply;

mod helpers;
mod routes;
pub(crate) use helpers::{
    RateLimiter, constant_time_eq, now_unix_ms, now_unix_secs, parse_query_string, sha256_hex,
    valid_redirect_uri,
};
use helpers::*;

pub(crate) const SCOPE_FILES: &str = "gemini.files";
pub(crate) const SCOPE_MCP: &str = "mcp";
const AUTHORIZE_TTL: Duration = Duration::from_secs(300);
const CODE_TTL: Duration = Duration::from_secs(60);
const ACCESS_TOKEN_TTL_SECS: u64 = 86_400;
const MAX_CLIENTS: usize = 100;
const MAX_PENDING_AUTH: usize = 64;
const MAX_CODES: usize = 100;
const MAX_TOKENS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum AuthMethod {
    None,
    ClientSecretPost,
    ClientSecretBasic,
}

impl AuthMethod {
    fn from_str(raw: Option<&str>) -> Self {
        match raw {
            Some("none") => Self::None,
            Some("client_secret_basic") => Self::ClientSecretBasic,
            _ => Self::ClientSecretPost,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientSecretPost => "client_secret_post",
            Self::ClientSecretBasic => "client_secret_basic",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct OAuthClient {
    name: String,
    client_uri: String,
    redirect_uris: Vec<String>,
    redirect_hosts: Vec<String>,
    auth_method: AuthMethod,
    secret_hash: Option<String>,
    scope: String,
    created_at_ms: u64,
    authorized_at_ms: Option<u64>,
    last_used_at_ms: Option<u64>,
    is_static: bool,
}

#[derive(Clone)]
enum PendingStatus {
    Pending,
    Approved(String),
    Denied,
}

struct PendingOAuth {
    verify_code: String,
    client_id: String,
    client_name: String,
    client_uri: String,
    redirect_uri: String,
    redirect_host: String,
    is_loopback: bool,
    state: String,
    challenge: String,
    scope: String,
    status: PendingStatus,
    created_at: Instant,
    created_at_ms: u64,
    expires_at_ms: u64,
    expires_at: Instant,
}

struct AuthCode {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scope: String,
    expires_at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum TokenKind {
    Access,
    Refresh,
}

#[derive(Clone, Serialize, Deserialize)]
struct TokenRecord {
    kind: TokenKind,
    client_id: String,
    scope: String,
    expires_at_secs: Option<u64>,
    created_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedOAuthStore {
    version: u32,
    clients: BTreeMap<String, OAuthClient>,
    tokens: BTreeMap<String, TokenRecord>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingOAuthPreview {
    pub(crate) req_id: String,
    pub(crate) verify_code: String,
    pub(crate) client_id: String,
    pub(crate) client_name: String,
    pub(crate) client_uri: String,
    pub(crate) redirect_host: String,
    pub(crate) redirect_uri: String,
    pub(crate) scope: String,
    pub(crate) is_loopback: bool,
    pub(crate) created_at_ms: u64,
    pub(crate) expires_at_ms: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApprovedClientSummary {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) client_uri: String,
    pub(crate) redirect_hosts: Vec<String>,
    pub(crate) scope: String,
    pub(crate) authorized_at_ms: u64,
    pub(crate) last_used_at_ms: Option<u64>,
    pub(crate) access_expires_at_ms: Option<u64>,
    pub(crate) has_refresh_token: bool,
    pub(crate) is_static: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StaticClientCredentials {
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) redirect_uri: String,
    pub(crate) name: String,
}

struct BuiltinState {
    clients: BTreeMap<String, OAuthClient>,
    pending: BTreeMap<String, PendingOAuth>,
    codes: BTreeMap<String, AuthCode>,
    tokens: BTreeMap<String, TokenRecord>,
    register_limiter: RateLimiter,
    token_req_limiter: RateLimiter,
    token_fail_limiter: RateLimiter,
    bearer_fail_limiter: RateLimiter,
}

impl BuiltinState {
    fn new() -> Self {
        Self {
            clients: BTreeMap::new(),
            pending: BTreeMap::new(),
            codes: BTreeMap::new(),
            tokens: BTreeMap::new(),
            register_limiter: RateLimiter::new(Duration::from_secs(60), 20, 20),
            token_req_limiter: RateLimiter::new(Duration::from_secs(60), 30, 60),
            token_fail_limiter: RateLimiter::new(Duration::from_secs(60), 15, 30),
            bearer_fail_limiter: RateLimiter::new(Duration::from_secs(60), 20, 60),
        }
    }

    fn prune(&mut self) {
        let now_inst = Instant::now();
        let now_secs = now_unix_secs();
        self.pending.retain(|_, p| p.expires_at > now_inst);
        self.codes.retain(|_, c| c.expires_at > now_inst);
        self.tokens
            .retain(|_, t| t.expires_at_secs.is_none_or(|exp| exp > now_secs));
    }

    fn prune_clients_if_needed(&mut self) {
        while self.clients.len() >= MAX_CLIENTS {
            let victim = self
                .clients
                .iter()
                .filter(|(_, c)| c.authorized_at_ms.is_none())
                .min_by_key(|(_, c)| c.created_at_ms)
                .map(|(id, _)| id.clone())
                .or_else(|| {
                    self.clients
                        .iter()
                        .min_by_key(|(_, c)| c.created_at_ms)
                        .map(|(id, _)| id.clone())
                });
            match victim {
                Some(id) => {
                    self.clients.remove(&id);
                }
                None => break,
            }
        }
    }

    fn mint_tokens(
        &mut self,
        client_id: &str,
        existing_refresh: Option<&str>,
        scope: &str,
    ) -> Value {
        let now_secs = now_unix_secs();
        let now_ms = now_unix_ms();
        // Keep at most 1 prior access token per client to avoid unbounded growth.
        let mut prior: Vec<(String, u64)> = self
            .tokens
            .iter()
            .filter(|(_, r)| r.kind == TokenKind::Access && r.client_id == client_id)
            .map(|(h, r)| (h.clone(), r.created_at_ms))
            .collect();
        if prior.len() > 1 {
            prior.sort_by_key(|(_, ts)| *ts);
            for (h, _) in &prior[..prior.len() - 1] {
                self.tokens.remove(h);
            }
        }
        if self.tokens.len() >= MAX_TOKENS {
            self.prune();
        }
        let access = crate::security::random_prefixed_id("gwb_at_");
        self.tokens.insert(
            sha256_hex(&access),
            TokenRecord {
                kind: TokenKind::Access,
                client_id: client_id.to_owned(),
                scope: scope.to_owned(),
                expires_at_secs: Some(now_secs.saturating_add(ACCESS_TOKEN_TTL_SECS)),
                created_at_ms: now_ms,
            },
        );
        let refresh = match existing_refresh {
            Some(rt) => rt.to_owned(),
            None => {
                let rt = crate::security::random_prefixed_id("gwb_rt_");
                self.tokens.insert(
                    sha256_hex(&rt),
                    TokenRecord {
                        kind: TokenKind::Refresh,
                        client_id: client_id.to_owned(),
                        scope: scope.to_owned(),
                        expires_at_secs: None,
                        created_at_ms: now_ms,
                    },
                );
                rt
            }
        };
        json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": ACCESS_TOKEN_TTL_SECS,
            "refresh_token": refresh,
            "scope": scope
        })
    }
}

pub(crate) struct BuiltinOAuth {
    state: Mutex<BuiltinState>,
    store_path: Option<PathBuf>,
}

impl BuiltinOAuth {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(BuiltinState::new()),
            store_path: None,
        }
    }

    pub(crate) fn load_or_new(store_path: PathBuf) -> Self {
        let mut state = BuiltinState::new();
        if let Ok(bytes) = fs::read(&store_path)
            && let Ok(loaded) = serde_json::from_slice::<PersistedOAuthStore>(&bytes)
            && loaded.version == 1
        {
            state.clients = loaded.clients;
            state.tokens = loaded.tokens;
            state.prune();
        }
        Self {
            state: Mutex::new(state),
            store_path: Some(store_path),
        }
    }

    fn persist(&self, guard: &mut BuiltinState) {
        let Some(path) = &self.store_path else {
            return;
        };
        guard.prune();
        let Some(parent) = path.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let snapshot = PersistedOAuthStore {
            version: 1,
            clients: guard.clients.clone(),
            tokens: guard.tokens.clone(),
        };
        let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) else {
            return;
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("gemini-web-oauth.json");
        let tmp = parent.join(format!("{name}.tmp.{}", std::process::id()));
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
        let _ = fs::remove_file(&tmp);
    }

    pub(crate) fn metadata_url(&self, public_base: &str) -> String {
        format!("{public_base}/.well-known/oauth-protected-resource/mcp")
    }

    pub(crate) fn authenticate_bearer(
        &self,
        req: &HttpRequest,
        header: Option<&str>,
    ) -> Result<Option<String>, u64> {
        let rate_key = rate_key_for_request(req);
        let mut guard = self.state.lock().map_err(|_| 60_u64)?;
        guard.prune();
        if let Err(retry) = guard.bearer_fail_limiter.check(&rate_key) {
            return Err(retry);
        }
        let Some((scheme, token)) = header.and_then(|h| h.split_once(' ')) else {
            return Ok(None);
        };
        if !scheme.eq_ignore_ascii_case("bearer")
            || token.is_empty()
            || token.len() > 8192
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            let _ = guard.bearer_fail_limiter.record(&rate_key);
            return Ok(None);
        }
        let hash = sha256_hex(token);
        let now_secs = now_unix_secs();
        let client_id = guard
            .tokens
            .get(&hash)
            .filter(|r| {
                r.kind == TokenKind::Access && r.expires_at_secs.is_some_and(|exp| exp > now_secs)
            })
            .map(|r| r.client_id.clone());
        let Some(client_id) = client_id else {
            let _ = guard.bearer_fail_limiter.record(&rate_key);
            return Ok(None);
        };
        let mut should_persist = false;
        let now_ms = now_unix_ms();
        if let Some(client) = guard.clients.get_mut(&client_id) {
            let prev = client.last_used_at_ms.unwrap_or(0);
            if now_ms.saturating_sub(prev) >= 60_000 {
                client.last_used_at_ms = Some(now_ms);
                should_persist = true;
            }
        }
        if should_persist {
            self.persist(&mut guard);
        }
        Ok(Some(sha256_hex(&format!("builtin\n{client_id}"))))
    }

    pub(crate) fn snapshot(
        &self,
    ) -> (Vec<PendingOAuthPreview>, Vec<ApprovedClientSummary>) {
        let Ok(mut guard) = self.state.lock() else {
            return (Vec::new(), Vec::new());
        };
        guard.prune();
        let now_secs = now_unix_secs();
        let mut pending: Vec<PendingOAuthPreview> = guard
            .pending
            .iter()
            .filter(|(_, p)| matches!(p.status, PendingStatus::Pending))
            .map(|(req_id, p)| PendingOAuthPreview {
                req_id: req_id.clone(),
                verify_code: p.verify_code.clone(),
                client_id: p.client_id.clone(),
                client_name: p.client_name.clone(),
                client_uri: p.client_uri.clone(),
                redirect_host: p.redirect_host.clone(),
                redirect_uri: p.redirect_uri.clone(),
                scope: p.scope.clone(),
                is_loopback: p.is_loopback,
                created_at_ms: p.created_at_ms,
                expires_at_ms: p.expires_at_ms,
            })
            .collect();
        pending.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));

        let mut access_exp: BTreeMap<&str, u64> = BTreeMap::new();
        let mut has_refresh: BTreeMap<&str, bool> = BTreeMap::new();
        for rec in guard.tokens.values() {
            match rec.kind {
                TokenKind::Access => {
                    if let Some(exp) = rec.expires_at_secs
                        && exp > now_secs
                    {
                        let exp_ms = exp.saturating_mul(1000);
                        access_exp
                            .entry(rec.client_id.as_str())
                            .and_modify(|prev| *prev = (*prev).max(exp_ms))
                            .or_insert(exp_ms);
                    }
                }
                TokenKind::Refresh => {
                    has_refresh.insert(rec.client_id.as_str(), true);
                }
            }
        }
        let mut approved: Vec<ApprovedClientSummary> = guard
            .clients
            .iter()
            .filter_map(|(id, c)| {
                let authorized_at_ms = c.authorized_at_ms?;
                Some(ApprovedClientSummary {
                    id: id.clone(),
                    name: c.name.clone(),
                    client_uri: c.client_uri.clone(),
                    redirect_hosts: c.redirect_hosts.clone(),
                    scope: c.scope.clone(),
                    authorized_at_ms,
                    last_used_at_ms: c.last_used_at_ms,
                    access_expires_at_ms: access_exp.get(id.as_str()).copied(),
                    has_refresh_token: has_refresh.get(id.as_str()).copied().unwrap_or(false),
                    is_static: c.is_static,
                })
            })
            .collect();
        approved.sort_by(|a, b| b.authorized_at_ms.cmp(&a.authorized_at_ms));
        (pending, approved)
    }

    pub(crate) fn decide(&self, req_id: &str, approve: bool) -> Result<String, String> {
        let mut guard = self.state.lock().map_err(|_| "无法读取 OAuth 状态")?;
        guard.prune();
        let (client_id, redirect_uri, challenge, scope, name) = {
            let pending = guard
                .pending
                .get_mut(req_id)
                .filter(|p| matches!(p.status, PendingStatus::Pending))
                .ok_or("此授权请求已处理或已过期")?;
            if !approve {
                pending.status = PendingStatus::Denied;
                pending.expires_at = Instant::now() + CODE_TTL;
                return Ok(format!("已拒绝来自 {} 的 OAuth 登录", pending.client_name));
            }
            (
                pending.client_id.clone(),
                pending.redirect_uri.clone(),
                pending.challenge.clone(),
                pending.scope.clone(),
                pending.client_name.clone(),
            )
        };
        let Some(client) = guard.clients.get_mut(&client_id) else {
            guard.pending.remove(req_id);
            return Err("客户端注册信息已失效".into());
        };
        client.authorized_at_ms = Some(now_unix_ms());
        let code = crate::security::random_prefixed_id("gwb_code_");
        if guard.codes.len() >= MAX_CODES {
            guard.codes.clear();
        }
        guard.codes.insert(
            code.clone(),
            AuthCode {
                client_id,
                redirect_uri,
                challenge,
                scope,
                expires_at: Instant::now() + CODE_TTL,
            },
        );
        if let Some(pending) = guard.pending.get_mut(req_id) {
            pending.status = PendingStatus::Approved(code);
            pending.expires_at = Instant::now() + CODE_TTL;
        }
        self.persist(&mut guard);
        Ok(format!("已批准 {name} 登录"))
    }

    pub(crate) fn create_static_client(
        &self,
        name: &str,
        redirect_uri: &str,
    ) -> Result<StaticClientCredentials, String> {
        let clean_uri = redirect_uri.trim();
        if !valid_redirect_uri(clean_uri) {
            return Err("回调地址必须是有效的 HTTPS URL 或本机回环地址".into());
        }
        let parsed = Url::parse(clean_uri).map_err(|_| "回调地址格式无效")?;
        let host = parsed.host_str().unwrap_or_default().to_owned();
        let clean_name = name.trim();
        let display_name = if clean_name.is_empty() {
            host.clone()
        } else {
            clean_name.chars().take(120).collect()
        };
        let client_id = crate::security::random_prefixed_id("gwb_static_");
        let client_secret = crate::security::random_prefixed_id("gwb_sec_");
        let mut guard = self.state.lock().map_err(|_| "无法读取 OAuth 状态")?;
        guard.prune_clients_if_needed();
        guard.clients.insert(
            client_id.clone(),
            OAuthClient {
                name: display_name.clone(),
                client_uri: String::new(),
                redirect_uris: vec![clean_uri.to_owned()],
                redirect_hosts: vec![host],
                auth_method: AuthMethod::ClientSecretPost,
                secret_hash: Some(sha256_hex(&client_secret)),
                scope: SCOPE_FILES.to_owned(),
                created_at_ms: now_unix_ms(),
                authorized_at_ms: None,
                last_used_at_ms: None,
                is_static: true,
            },
        );
        self.persist(&mut guard);
        Ok(StaticClientCredentials {
            client_id,
            client_secret,
            redirect_uri: clean_uri.to_owned(),
            name: display_name,
        })
    }

    pub(crate) fn revoke_client(&self, client_id: &str) -> Result<String, String> {
        let mut guard = self.state.lock().map_err(|_| "无法读取 OAuth 状态")?;
        let Some(client) = guard.clients.remove(client_id) else {
            return Err("未找到指定客户端".into());
        };
        guard.tokens.retain(|_, r| r.client_id != client_id);
        guard.codes.retain(|_, c| c.client_id != client_id);
        guard.pending.retain(|_, p| p.client_id != client_id);
        self.persist(&mut guard);
        Ok(format!("已撤销客户端 {} 的访问权限", client.name))
    }

    pub(crate) fn revoke_all(&self) -> Result<String, String> {
        let mut guard = self.state.lock().map_err(|_| "无法读取 OAuth 状态")?;
        let clients = guard.clients.len();
        let tokens = guard.tokens.len();
        guard.clients.clear();
        guard.tokens.clear();
        guard.codes.clear();
        guard.pending.clear();
        self.persist(&mut guard);
        Ok(format!("已撤销 {clients} 个客户端和 {tokens} 个令牌"))
    }
}
