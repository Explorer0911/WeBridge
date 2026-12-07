use super::*;

pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

pub(crate) fn sha256_hex(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub(crate) fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut diff = left.len() ^ right.len();
    let width = left.len().max(right.len());
    for i in 0..width {
        diff |= usize::from(
            left.get(i).copied().unwrap_or_default() ^ right.get(i).copied().unwrap_or_default(),
        );
    }
    diff == 0
}

pub(super) fn percent_decode(raw: &str, plus_as_space: bool) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn parse_query_string(raw: &str) -> Vec<(String, String)> {
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k, true), percent_decode(v, true)),
            None => (percent_decode(pair, true), String::new()),
        })
        .collect()
}

pub(super) fn query_param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub(super) fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub(super) fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) struct RateLimiter {
    window: Duration,
    max_per_key: usize,
    max_global: usize,
    buckets: BTreeMap<String, VecDeque<Instant>>,
    global: VecDeque<Instant>,
}

impl RateLimiter {
    pub(crate) fn new(window: Duration, max_per_key: usize, max_global: usize) -> Self {
        Self {
            window,
            max_per_key,
            max_global,
            buckets: BTreeMap::new(),
            global: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        let cutoff = now.checked_sub(self.window).unwrap_or(now);
        while self.global.front().is_some_and(|t| *t <= cutoff) {
            self.global.pop_front();
        }
        self.buckets.retain(|_, q| {
            while q.front().is_some_and(|t| *t <= cutoff) {
                q.pop_front();
            }
            !q.is_empty()
        });
    }

    pub(crate) fn check(&mut self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        self.prune(now);
        if self.global.len() >= self.max_global {
            return Err(retry_after_secs(self.window, self.global.front().copied(), now));
        }
        if let Some(q) = self.buckets.get(key)
            && q.len() >= self.max_per_key
        {
            return Err(retry_after_secs(self.window, q.front().copied(), now));
        }
        Ok(())
    }

    pub(crate) fn record(&mut self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        self.prune(now);
        if self.buckets.len() >= 512 && !self.buckets.contains_key(key) {
            self.buckets.clear();
        }
        if self.global.len() >= self.max_global {
            return Err(retry_after_secs(self.window, self.global.front().copied(), now));
        }
        let window = self.window;
        let max_per_key = self.max_per_key;
        let q = self.buckets.entry(key.to_owned()).or_default();
        if q.len() >= max_per_key {
            return Err(retry_after_secs(window, q.front().copied(), now));
        }
        q.push_back(now);
        self.global.push_back(now);
        Ok(())
    }

    pub(crate) fn consume(&mut self, key: &str) -> Result<(), u64> {
        self.record(key)
    }
}

pub(super) fn retry_after_secs(window: Duration, oldest: Option<Instant>, now: Instant) -> u64 {
    oldest
        .and_then(|t| (t + window).checked_duration_since(now))
        .map_or(60, |d| d.as_secs().max(1))
}

pub(super) fn rate_key_for_request(req: &HttpRequest) -> String {
    req.unique_header("CF-Connecting-IP")
        .ok()
        .flatten()
        .or_else(|| {
            req.unique_header("X-Forwarded-For")
                .ok()
                .flatten()
                .and_then(|v| v.split(',').next())
                .map(str::trim)
        })
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .unwrap_or("local")
        .to_owned()
}

pub(super) fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]"
    )
}

pub(crate) fn valid_redirect_uri(value: &str) -> bool {
    let Ok(url) = Url::parse(value.trim()) else {
        return false;
    };
    if url.fragment().is_some() || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some_and(|h| !h.is_empty()),
        "http" => url.host_str().is_some_and(is_loopback_host),
        _ => false,
    }
}

pub(super) fn redirect_uri_matches(registered: &str, candidate: &str) -> bool {
    if registered == candidate {
        return true;
    }
    let (Ok(a), Ok(b)) = (Url::parse(registered), Url::parse(candidate)) else {
        return false;
    };
    if a.scheme() != "http" || b.scheme() != "http" {
        return false;
    }
    let (Some(ha), Some(hb)) = (a.host_str(), b.host_str()) else {
        return false;
    };
    is_loopback_host(ha)
        && ha.eq_ignore_ascii_case(hb)
        && a.path() == b.path()
        && a.query() == b.query()
        && b.fragment().is_none()
        && b.username().is_empty()
        && b.password().is_none()
}

pub(super) fn parse_supported_scopes(raw: Option<&str>) -> Result<String, ()> {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return Ok(SCOPE_FILES.to_owned());
    }
    let mut has_files = false;
    let mut has_mcp = false;
    for part in trimmed.split_ascii_whitespace() {
        match part {
            SCOPE_FILES => has_files = true,
            SCOPE_MCP => has_mcp = true,
            _ => return Err(()),
        }
    }
    let mut out = Vec::new();
    if has_files {
        out.push(SCOPE_FILES);
    }
    if has_mcp {
        out.push(SCOPE_MCP);
    }
    if out.is_empty() {
        Err(())
    } else {
        Ok(out.join(" "))
    }
}

pub(super) fn generate_verify_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 6];
    let _ = getrandom::fill(&mut bytes);
    let mut chars = [b'A'; 6];
    for i in 0..6 {
        chars[i] = ALPHABET[usize::from(bytes[i]) % ALPHABET.len()];
    }
    let s = std::str::from_utf8(&chars).unwrap_or("AAAAAA");
    format!("{}-{}", &s[..3], &s[3..6])
}

pub(super) fn pkce_s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub(super) fn oauth_error(status_code: u16, error: &str, description: &str) -> HttpReply {
    let status = match status_code {
        401 => "401 Unauthorized",
        405 => "405 Method Not Allowed",
        409 => "409 Conflict",
        _ => "400 Bad Request",
    };
    HttpReply::json_status(
        status,
        json!({ "error": error, "error_description": description }),
    )
}

pub(super) fn rate_limited_reply(retry_after: u64, description: &str) -> HttpReply {
    let mut reply = HttpReply::json_status(
        "429 Too Many Requests",
        json!({ "error": "rate_limited", "error_description": description }),
    );
    reply.retry_after = Some(retry_after);
    reply
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_authorize_html(
    req_id: &str,
    verify_code: &str,
    client_id: &str,
    client_name: &str,
    client_uri: &str,
    redirect_host: &str,
    redirect_uri: &str,
    scope: &str,
    is_loopback: bool,
) -> HttpReply {
    let mut nonce_bytes = [0u8; 16];
    let _ = getrandom::fill(&mut nonce_bytes);
    let nonce = base64::engine::general_purpose::STANDARD.encode(nonce_bytes);
    let client_uri_row = if client_uri.is_empty() {
        String::new()
    } else {
        format!(
            "<div><strong>Client URI:</strong> <code>{}</code></div>",
            escape_html(client_uri)
        )
    };
    let loopback_warn = if is_loopback {
        "<div class=\"warn\"><strong>Localhost callback:</strong> This client redirects to a local loopback address. Only approve if you started this authorization yourself.</div>"
    } else {
        ""
    };
    let html = format!(
        r#"<!DOCTYPE html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>授权 WeBridge</title>
<style>body{{font-family:system-ui,-apple-system,"Segoe UI",sans-serif;background:#f5f5f7;color:#1d1d1f;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:16px}}
.box{{max-width:480px;width:100%;background:#fff;border:1px solid rgba(29,29,31,.12);border-radius:16px;padding:24px;box-sizing:border-box;box-shadow:0 16px 40px rgba(0,0,0,.08)}}
h1{{font-size:18px;margin:0 0 10px}}p{{font-size:13px;color:#6e6e73;line-height:1.5;margin:0 0 12px}}code{{color:#0071e3;word-break:break-all;font-family:ui-monospace,Consolas,monospace}}
.meta{{background:#f5f5f7;border-radius:10px;padding:12px;margin:0 0 14px;font-size:12px;color:#3a3a3c;word-break:break-all}}
.meta div+div{{margin-top:6px}}.warn{{background:#fff5df;border:1px solid rgba(255,149,0,.35);color:#8a5200;border-radius:10px;padding:10px 12px;font-size:12px;margin:0 0 14px;line-height:1.45}}
.wait{{background:rgba(0,113,227,.06);border:1px solid rgba(0,113,227,.22);border-radius:12px;padding:16px;text-align:center}}
.wait-title{{font-size:14px;font-weight:650;margin-bottom:6px}}
.code{{display:inline-block;font-family:ui-monospace,Consolas,monospace;font-size:26px;font-weight:750;letter-spacing:.16em;color:#0071e3;background:#fff;border:1px solid rgba(0,113,227,.3);border-radius:10px;padding:8px 18px;margin:8px 0}}
.status{{font-size:12px;color:#3a3a3c;margin-top:6px}}</style></head>
<body><div class="box">
<h1>授权访问 WeBridge</h1>
<p><strong>{name}</strong> 正在请求访问你本地批准的工作区文件，请核对以下信息并在电脑端弹窗确认：</p>
<div class="meta">
<div><strong>客户端：</strong> <code>{name}</code></div>
<div><strong>Client ID：</strong> <code>{cid}</code></div>
{client_uri_row}
<div><strong>申请权限：</strong> <code>{scope}</code></div>
<div><strong>回调域名：</strong> <code>{rhost}</code></div>
<div><strong>回调地址：</strong> <code>{ruri}</code></div>
</div>
{loopback_warn}
<div class="wait">
<div class="wait-title">请在电脑端 WeBridge 窗口确认</div>
<p style="margin:0 0 4px">核对下方 6 位验证码一致后点击「批准登录」：</p>
<div class="code">{vcode}</div>
<div class="status" id="authStatus" data-req-id="{req_id}">正在等待桌面端确认…</div>
<noscript><p style="margin-top:10px">确认后请<a href="/oauth/authorize/complete?req_id={req_id_q}">点击此处继续</a>。</p></noscript>
</div>
<script nonce="{nonce}">
(function(){{
  var el = document.getElementById('authStatus');
  if (!el) return;
  var reqId = el.getAttribute('data-req-id') || '';
  var timer = setInterval(function(){{
    fetch('/oauth/authorize/status?req_id=' + encodeURIComponent(reqId), {{ cache: 'no-store' }})
      .then(function(r){{ return r.json(); }})
      .then(function(d){{
        if (!d || d.status === 'pending') return;
        clearInterval(timer);
        if (d.status === 'approved' || d.status === 'denied') {{
          el.textContent = d.status === 'approved' ? '已批准，正在返回客户端…' : '已拒绝，正在返回客户端…';
          window.location.replace('/oauth/authorize/complete?req_id=' + encodeURIComponent(reqId));
        }} else {{
          el.textContent = '授权请求已过期，请从 Gemini 重新发起连接。';
        }}
      }})
      .catch(function(){{}});
  }}, 1200);
}})();
</script>
</div></body></html>"#,
        name = escape_html(client_name),
        cid = escape_html(client_id),
        client_uri_row = client_uri_row,
        scope = escape_html(scope),
        rhost = escape_html(redirect_host),
        ruri = escape_html(redirect_uri),
        loopback_warn = loopback_warn,
        vcode = escape_html(verify_code),
        req_id = escape_html(req_id),
        req_id_q = percent_encode_component(req_id),
        nonce = escape_html(&nonce),
    );
    HttpReply::html(html, nonce)
}
