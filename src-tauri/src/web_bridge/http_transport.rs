use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::VecDeque, io::Write, net::TcpStream, sync::{Mutex, atomic::{AtomicBool, Ordering}}};
use tauri::Url;

use crate::http_request::HttpRequest;

use super::{
    CONFIG_FILE_NAME, MAX_LOG_ENTRIES, loopback, oauth,
    oauth::{BuiltinOAuth, now_unix_ms},
    super::gateway::{Gateway, LIMIT, PUBLIC_PATH, RpcDispatch},
};

pub(crate) struct HttpReply {
    pub(crate) status: &'static str,
    pub(crate) content_type: &'static str,
    pub(crate) session: Option<String>,
    pub(crate) auth: Option<String>,
    pub(crate) location: Option<String>,
    pub(crate) allow: Option<&'static str>,
    pub(crate) retry_after: Option<u64>,
    pub(crate) csp: Option<String>,
    pub(crate) cors_origin: Option<String>,
    pub(crate) private_network: bool,
    pub(crate) body: Option<Vec<u8>>,
    // Internal classification only; never serialized into the HTTP response.
    pub(crate) tool_error: Option<bool>,
    pub(crate) protocol_error: bool,
}

impl HttpReply {
    pub(crate) fn empty(status: &'static str) -> Self {
        Self {
            status,
            content_type: "application/json",
            session: None,
            auth: None,
            location: None,
            allow: None,
            retry_after: None,
            csp: None,
            cors_origin: None,
            private_network: false,
            body: None,
            tool_error: None,
            protocol_error: false,
        }
    }

    pub(crate) fn json(body: Value) -> Self {
        Self::json_status("200 OK", body)
    }

    pub(crate) fn json_status(status: &'static str, body: Value) -> Self {
        Self {
            status,
            body: Some(body.to_string().into_bytes()),
            ..Self::empty(status)
        }
    }

    pub(crate) fn method_not_allowed(allow: &'static str) -> Self {
        Self {
            allow: Some(allow),
            ..Self::empty("405 Method Not Allowed")
        }
    }

    pub(crate) fn redirect(location: String) -> Self {
        Self {
            location: Some(location),
            ..Self::empty("302 Found")
        }
    }

    pub(crate) fn html(html: String, nonce: String) -> Self {
        Self {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            csp: Some(format!(
                "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; connect-src 'self'; frame-ancestors 'none'"
            )),
            body: Some(html.into_bytes()),
            ..Self::empty("200 OK")
        }
    }

    pub(crate) fn send(self, stream: &mut TcpStream) -> std::io::Result<()> {
        let body = self.body.unwrap_or_default();
        write!(
            stream,
            "HTTP/1.1 {}\r\nConnection: close\r\nCache-Control: no-store\r\nPragma: no-cache\r\nContent-Type: {}\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Length: {}\r\n",
            self.status,
            self.content_type,
            body.len()
        )?;
        if let Some(session) = self.session {
            write!(stream, "Mcp-Session-Id: {session}\r\n")?;
        }
        if let Some(auth) = self.auth {
            write!(stream, "WWW-Authenticate: {auth}\r\n")?;
        }
        if let Some(location) = self.location {
            write!(stream, "Location: {location}\r\n")?;
        }
        if let Some(allow) = self.allow {
            write!(stream, "Allow: {allow}\r\n")?;
        }
        if let Some(retry) = self.retry_after {
            write!(stream, "Retry-After: {retry}\r\n")?;
        }
        if let Some(csp) = self.csp {
            write!(stream, "Content-Security-Policy: {csp}\r\n")?;
        }
        if let Some(origin) = self.cors_origin {
            write!(
                stream,
                "Access-Control-Allow-Origin: {origin}\r\nVary: Origin, Access-Control-Request-Method, Access-Control-Request-Headers, Access-Control-Request-Private-Network\r\nAccess-Control-Allow-Methods: POST, DELETE, GET, OPTIONS\r\nAccess-Control-Allow-Headers: {}\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\n",
                loopback::HEADERS.join(", ")
            )?;
            if self.private_network {
                write!(stream, "Access-Control-Allow-Private-Network: true\r\n")?;
            }
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(&body)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LogEntry {
    pub(crate) ts_ms: u64,
    pub(crate) message: String,
}

#[derive(Clone, Default, Serialize)]
pub(crate) struct CommandDetails {
    pub(crate) command: String,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) truncated: bool,
}

pub(crate) type CommandLog<'a> = dyn Fn(&str, CommandDetails) + 'a;

pub(crate) fn push_log(logs: &Mutex<VecDeque<LogEntry>>, message: &str) {
    push_log_entry(logs, message, CommandDetails::default());
}

pub(crate) fn push_log_entry(
    logs: &Mutex<VecDeque<LogEntry>>,
    message: &str,
    details: CommandDetails,
) {
    let _ = details;
    if let Ok(mut guard) = logs.lock() {
        let now = now_unix_ms();
        let trimmed: String = message.chars().take(240).collect();
        if trimmed == "建立新的 MCP 会话"
            && let Some(last) = guard.back_mut()
            && now.saturating_sub(last.ts_ms) <= 60_000
        {
            if last.message == trimmed {
                last.message = format!("{trimmed} (×2)");
                last.ts_ms = now;
                return;
            }
            if let Some(rest) = last.message.strip_prefix("建立新的 MCP 会话 (×")
                && let Some(num_str) = rest.strip_suffix(')')
                && let Ok(n) = num_str.parse::<u32>()
            {
                last.message = format!("{trimmed} (×{})", n.saturating_add(1));
                last.ts_ms = now;
                return;
            }
        }
        while guard.len() >= MAX_LOG_ENTRIES {
            guard.pop_front();
        }
        guard.push_back(LogEntry {
            ts_ms: now,
            message: trimmed,
        });
    }
}

pub(crate) fn split_request_target(raw: &str) -> (&str, &str) {
    match raw.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw, ""),
    }
}

pub(crate) fn host_authority(base_url: &str) -> Option<String> {
    let parsed = Url::parse(base_url).ok()?;
    let host = parsed.host_str()?;
    Some(
        parsed
            .port()
            .map_or_else(|| host.to_owned(), |p| format!("{host}:{p}")),
    )
}

pub(crate) fn host_matches(req: &HttpRequest, port: u16, public_base: Option<&str>) -> Result<bool, ()> {
    let host = req.unique_header("Host")?;
    let Some(h) = host else {
        return Ok(false);
    };
    if h.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
        || h.eq_ignore_ascii_case(&format!("localhost:{port}"))
    {
        return Ok(true);
    }
    if let Some(base) = public_base
        && let Some(authority) = host_authority(base)
        && h.eq_ignore_ascii_case(&authority)
    {
        return Ok(true);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_request(
    req: HttpRequest,
    gateway: &Mutex<Gateway>,
    auth: Option<&BuiltinOAuth>,
    port: u16,
    public_base: Option<&str>,
    local: Option<&loopback::Access>,
    on_new_oauth: &dyn Fn(&str),
    on_new_ticket: &dyn Fn(&str),
    on_log: &dyn Fn(&str),
    on_command: &CommandLog<'_>,
    stopping: &AtomicBool,
) -> HttpReply {
    let reply = handle_request_inner(req, gateway, auth, port, public_base, local,
        on_new_oauth, on_new_ticket, on_log, on_command, stopping);
    let reason=match reply.status {
        "401 Unauthorized"=>Some("authentication_rejected"),
        "403 Forbidden"=>Some("origin_or_access_rejected"),
        "429 Too Many Requests"=>Some("rate_limited"),
        "421 Misdirected Request"=>Some("host_rejected"),
        _=>None,
    };
    if let Some(reason)=reason && let Ok(gateway)=gateway.lock() {
        super::super::connection_diagnostics::update(&gateway.connection_evidence,|o|o.reject(reason));
    }
    reply
}

#[allow(clippy::too_many_arguments)]
fn handle_request_inner(
    req: HttpRequest,
    gateway: &Mutex<Gateway>,
    auth: Option<&BuiltinOAuth>,
    port: u16,
    public_base: Option<&str>,
    local: Option<&loopback::Access>,
    on_new_oauth: &dyn Fn(&str),
    on_new_ticket: &dyn Fn(&str),
    on_log: &dyn Fn(&str),
    on_command: &CommandLog<'_>,
    stopping: &AtomicBool,
) -> HttpReply {
    let host_base = if local.is_some() { None } else { public_base };
    let Ok(host_ok) = host_matches(&req, port, host_base) else {
        return HttpReply::empty("400 Bad Request");
    };
    if !host_ok {
        let host_label = req.unique_header("Host").ok().flatten().unwrap_or("-");
        on_log(&format!("拒绝不匹配的 Host 请求 (421): {host_label}"));
        return HttpReply::empty("421 Misdirected Request");
    }

    let (path, query) = split_request_target(&req.path);
    if let Some(local) = local {
        return local.handle(
            &req,
            path,
            query,
            gateway,
            on_new_ticket,
            on_log,
            on_command,
            stopping,
        );
    }
    let Some(auth) = auth else {
        return HttpReply::empty("503 Service Unavailable");
    };
    let fallback_base = format!("http://127.0.0.1:{port}");
    let effective_base = public_base.unwrap_or(&fallback_base);

    if let Some(reply) = auth.handle_route(&req, path, query, effective_base, on_new_oauth, on_log)
    {
        return reply;
    }

    if path != PUBLIC_PATH {
        return HttpReply::empty("404 Not Found");
    }

    if !matches!(req.unique_header("Origin"), Ok(None)) {
        on_log("拒绝携带 Origin 头的 /mcp 请求 (403)");
        return HttpReply::empty("403 Forbidden");
    }

    let Ok(header) = req.unique_header("Authorization") else {
        return HttpReply::empty("400 Bad Request");
    };
    if req.body.len() > LIMIT * 8 {
        return HttpReply::empty("413 Content Too Large");
    }
    dispatch_rpc_authorized(&req,gateway,|| {
        match auth.authenticate_bearer(&req, header) {
            Ok(Some(p)) => Ok(p),
            Ok(None) => {
                on_log("拒绝未授权或已失效的 /mcp Bearer 请求 (401)");
                Err(Box::new(HttpReply {
                    auth: Some(format!("Bearer resource_metadata=\"{}\", scope=\"{}\"",auth.metadata_url(effective_base),oauth::SCOPE_FILES)),
                    ..HttpReply::empty("401 Unauthorized")
                }))
            }
            Err(retry_after) => {
                on_log("触发 Bearer 鉴权失败速率限制 (429)");
                let mut reply=HttpReply::json_status("429 Too Many Requests",json!({"error":"rate_limited","error_description":"Too many failed authentication attempts"}));
                reply.retry_after=Some(retry_after);
                Err(Box::new(reply))
            }
        }
    },on_new_ticket,on_log,on_command,stopping)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_rpc(
    req: &HttpRequest,
    gateway: &Mutex<Gateway>,
    principal: &str,
    on_new_ticket: &dyn Fn(&str),
    on_log: &dyn Fn(&str),
    on_command: &CommandLog<'_>,
    stopping: &AtomicBool,
) -> HttpReply {
    dispatch_rpc_authorized(req,gateway,||Ok(principal.to_owned()),on_new_ticket,on_log,on_command,stopping)
}

// OAuth authentication and dispatch are serialized with revocation by the
// gateway lock; never hold the OAuth lock while waiting for the gateway.
#[allow(clippy::too_many_arguments)]
fn dispatch_rpc_authorized(
    req:&HttpRequest,
    gateway:&Mutex<Gateway>,
    authorize:impl FnOnce()->Result<String,Box<HttpReply>>,
    on_new_ticket:&dyn Fn(&str),
    on_log:&dyn Fn(&str),
    on_command:&CommandLog<'_>,
    stopping:&AtomicBool,
)->HttpReply {
    let (dispatch,evidence) = match gateway.lock() {
        Ok(mut gateway) if !stopping.load(Ordering::Acquire) => {
            let principal=match authorize(){Ok(principal)=>principal,Err(reply)=>return *reply};
            let evidence=std::sync::Arc::clone(&gateway.connection_evidence);
            super::super::connection_diagnostics::update(&evidence,|o|o.authenticated());
            (gateway.rpc(req, &principal, on_new_ticket, on_log),evidence)
        }
        _ => return HttpReply::empty("503 Service Unavailable"),
    };
    let reply=match dispatch {
        RpcDispatch::Reply(reply) => reply,
        RpcDispatch::Command(command) => command.execute(stopping, on_log, on_command),
    };
    super::super::connection_diagnostics::update(&evidence,|o| {
        if let Some(error)=reply.tool_error {o.tool_response(error);}
        match reply.status {
            "404 Not Found"=>o.reject("session_not_found"),
            "400 Bad Request"|"415 Unsupported Media Type"=>o.reject("invalid_mcp_request"),
            _ if reply.protocol_error=>o.reject("invalid_mcp_request"),
            _=>{},
        }
    });
    reply
}

pub(super) fn _config_store_name() -> &'static str {
    CONFIG_FILE_NAME
}
