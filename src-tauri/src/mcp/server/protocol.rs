use super::*;

#[derive(Debug)]
pub(crate) struct HttpRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl HttpRequest {
    pub(crate) fn unique_header(&self, name: &str) -> Result<Option<&str>, ()> {
        let mut matching = self.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let first = matching.next().map(|(_, value)| value.as_str());
        if matching.next().is_some() { Err(()) } else { Ok(first) }
    }
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HttpReadError {
    pub(crate) status: u16,
    pub(crate) cause: &'static str,
    pub(crate) respond: bool,
}

impl HttpReadError {
    pub(crate) const fn new(status: u16, cause: &'static str) -> Self {
        Self {
            status,
            cause,
            respond: true,
        }
    }

    pub(crate) const fn disconnected_before_request() -> Self {
        Self {
            status: 400,
            cause: "connection_closed_before_request",
            respond: false,
        }
    }
}

pub(crate) fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, HttpReadError> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if bytes.len() > MAX_HEADER_BYTES {
            return Err(HttpReadError::new(431, "header_too_large"));
        }
        let count = match stream.read(&mut chunk) {
            Ok(count) => count,
            Err(_) if bytes.is_empty() => {
                return Err(HttpReadError::disconnected_before_request());
            }
            Err(_) => return Err(HttpReadError::new(400, "socket_read_failure")),
        };
        if count == 0 {
            if bytes.is_empty() {
                return Err(HttpReadError::disconnected_before_request());
            }
            return Err(HttpReadError::new(400, "early_eof"));
        }
        bytes.extend_from_slice(&chunk[..count]);
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let header_text = std::str::from_utf8(&bytes[..header_end - 4])
        .map_err(|_| HttpReadError::new(400, "malformed_request"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(HttpReadError::new(400, "malformed_request"))?;
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts
        .next()
        .ok_or(HttpReadError::new(400, "malformed_request"))?
        .to_string();
    let path = request_parts
        .next()
        .ok_or(HttpReadError::new(400, "malformed_request"))?
        .to_string();
    if request_parts.next() != Some("HTTP/1.1") || request_parts.next().is_some() {
        return Err(HttpReadError::new(400, "malformed_request"));
    }
    let mut headers = Vec::new();
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or(HttpReadError::new(400, "malformed_request"))?;
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| HttpReadError::new(400, "malformed_request"))?;
            if content_length.replace(parsed).is_some() {
                return Err(HttpReadError::new(400, "ambiguous_body_framing"));
            }
            if parsed > MAX_BODY_BYTES {
                return Err(HttpReadError::new(413, "body_too_large"));
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.eq_ignore_ascii_case("chunked") {
                return Err(HttpReadError::new(400, "unsupported_transfer_encoding"));
            }
            chunked = true;
        }
        headers.push((name, value));
    }
    if chunked && content_length.is_some() {
        return Err(HttpReadError::new(400, "ambiguous_body_framing"));
    }
    let body = if chunked {
        read_chunked_body(stream, bytes[header_end..].to_vec())?
    } else {
        read_content_length_body(
            stream,
            bytes[header_end..].to_vec(),
            content_length.unwrap_or(0),
        )?
    };
    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

pub(crate) fn read_content_length_body(
    stream: &mut TcpStream,
    mut body: Vec<u8>,
    content_length: usize,
) -> Result<Vec<u8>, HttpReadError> {
    if body.len() > content_length {
        body.truncate(content_length);
    }
    let mut chunk = [0u8; 4096];
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let read_limit = remaining.min(chunk.len());
        let count = stream
            .read(&mut chunk[..read_limit])
            .map_err(|_| HttpReadError::new(400, "socket_read_failure"))?;
        if count == 0 {
            return Err(HttpReadError::new(400, "early_eof"));
        }
        body.extend_from_slice(&chunk[..count]);
    }
    Ok(body)
}

pub(crate) fn read_chunked_body(stream: &mut TcpStream, mut wire: Vec<u8>) -> Result<Vec<u8>, HttpReadError> {
    let mut decoded = Vec::new();
    let mut cursor = 0usize;
    let mut scratch = [0u8; 4096];

    fn read_more(
        stream: &mut TcpStream,
        wire: &mut Vec<u8>,
        scratch: &mut [u8],
    ) -> Result<(), HttpReadError> {
        if wire.len() >= MAX_CHUNKED_WIRE_BYTES {
            return Err(HttpReadError::new(413, "body_too_large"));
        }
        let limit = scratch
            .len()
            .min(MAX_CHUNKED_WIRE_BYTES.saturating_sub(wire.len()));
        let count = stream
            .read(&mut scratch[..limit])
            .map_err(|_| HttpReadError::new(400, "socket_read_failure"))?;
        if count == 0 {
            return Err(HttpReadError::new(400, "early_eof"));
        }
        wire.extend_from_slice(&scratch[..count]);
        Ok(())
    }

    loop {
        let line_end = loop {
            if let Some(relative) = wire[cursor..]
                .windows(2)
                .position(|window| window == b"\r\n")
            {
                break cursor + relative;
            }
            if wire.len().saturating_sub(cursor) > 128 {
                return Err(HttpReadError::new(400, "malformed_chunked_body"));
            }
            read_more(stream, &mut wire, &mut scratch)?;
        };
        let size_line = std::str::from_utf8(&wire[cursor..line_end])
            .map_err(|_| HttpReadError::new(400, "malformed_chunked_body"))?;
        let size_token = size_line.split(';').next().unwrap_or_default().trim();
        if size_token.is_empty() || size_token.len() > 16 {
            return Err(HttpReadError::new(400, "malformed_chunked_body"));
        }
        let size = usize::from_str_radix(size_token, 16)
            .map_err(|_| HttpReadError::new(400, "malformed_chunked_body"))?;
        cursor = line_end + 2;
        if size == 0 {
            loop {
                let trailer_end = loop {
                    if let Some(relative) = wire[cursor..]
                        .windows(2)
                        .position(|window| window == b"\r\n")
                    {
                        break cursor + relative;
                    }
                    if wire.len().saturating_sub(cursor) > MAX_HEADER_BYTES {
                        return Err(HttpReadError::new(431, "header_too_large"));
                    }
                    read_more(stream, &mut wire, &mut scratch)?;
                };
                if trailer_end == cursor {
                    return Ok(decoded);
                }
                let trailer = std::str::from_utf8(&wire[cursor..trailer_end])
                    .map_err(|_| HttpReadError::new(400, "malformed_chunked_body"))?;
                if !trailer.contains(':') {
                    return Err(HttpReadError::new(400, "malformed_chunked_body"));
                }
                cursor = trailer_end + 2;
            }
        }
        if decoded.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(HttpReadError::new(413, "body_too_large"));
        }
        let required = cursor
            .checked_add(size)
            .and_then(|end| end.checked_add(2))
            .ok_or(HttpReadError::new(413, "body_too_large"))?;
        while wire.len() < required {
            read_more(stream, &mut wire, &mut scratch)?;
        }
        if &wire[cursor + size..required] != b"\r\n" {
            return Err(HttpReadError::new(400, "malformed_chunked_body"));
        }
        decoded.extend_from_slice(&wire[cursor..cursor + size]);
        cursor = required;
    }
}


pub(crate) fn write_rpc_result(
    stream: &mut TcpStream,
    id: Value,
    result: Value,
    session: Option<&str>,
) -> Result<(), ()> {
    let request_key = session.map(|_| request_diagnostic_key(&id));
    let write_result = write_json(
        stream,
        200,
        &json!({"jsonrpc":"2.0","id":id,"result":result.clone()}),
        session,
    );
    match (session, request_key.as_deref()) {
        (Some(session), Some(request_key)) => {
            finalize_response_diagnostic(request_key, session, write_result, || {
                record_mcp_request_result(request_key, session, &result)
            })
        }
        _ => write_result,
    }
}

pub(crate) fn write_rpc_error(
    stream: &mut TcpStream,
    id: Value,
    code: i64,
    message: &str,
    session: Option<&str>,
) -> Result<(), ()> {
    let diagnostic = match code {
        -32700 => mcp_invalid("parse_error"),
        -32600 => mcp_invalid("invalid_request"),
        -32601 => mcp_invalid("method_not_found"),
        -32602 => mcp_invalid("invalid_params"),
        _ => mcp_unknown("internal_error"),
    };
    let request_key = session.map(|_| request_diagnostic_key(&id));
    let write_result = write_json(
        stream,
        200,
        &json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message,"data":diagnostic.to_value()}}),
        session,
    );
    match (session, request_key.as_deref()) {
        (Some(session), Some(request_key)) => {
            finalize_response_diagnostic(request_key, session, write_result, || {
                record_mcp_request_error(request_key, session, diagnostic)
            })
        }
        _ => write_result,
    }
}

pub(crate) fn finalize_response_diagnostic<F>(
    request_key: &str,
    session: &str,
    write_result: Result<(), ()>,
    delivered: F,
) -> Result<(), ()>
where
    F: FnOnce(),
{
    match write_result {
        Ok(()) => {
            delivered();
            Ok(())
        }
        Err(()) => {
            record_mcp_request_error(
                request_key,
                session,
                transport_unavailable("response_write_failure", None),
            );
            Err(())
        }
    }
}

pub(crate) fn request_diagnostic_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| "null".to_string())
}

pub(crate) fn finalize_special_handler_request(
    request_key: &str,
    session: &str,
    result: Result<(), ()>,
) -> Result<(), ()> {
    if result.is_err() {
        record_mcp_request_error(request_key, session, mcp_unknown("special_handler_aborted"));
    }
    result
}

pub(crate) fn write_http_diagnostic_error(stream: &mut TcpStream, error: HttpReadError) -> Result<(), ()> {
    let diagnostic = transport_unavailable(error.cause, Some(error.status));
    write_mcp_http_error(stream, error.status, diagnostic, None)
}

pub(crate) fn write_mcp_http_error(
    stream: &mut TcpStream,
    status: u16,
    mut diagnostic: ErrorDiagnostic,
    session: Option<&str>,
) -> Result<(), ()> {
    diagnostic.http_status = Some(status);
    write_json(
        stream,
        status,
        &json!({"error":diagnostic.to_value()}),
        session,
    )
}

pub(crate) fn write_json(
    stream: &mut TcpStream,
    status: u16,
    value: &Value,
    session: Option<&str>,
) -> Result<(), ()> {
    let body = serde_json::to_vec(value).map_err(|_| ())?;
    write_response(stream, status, Some("application/json"), &body, session)
}

pub(crate) fn write_empty(stream: &mut TcpStream, status: u16, session: Option<&str>) -> Result<(), ()> {
    write_response(stream, status, None, &[], session)
}

pub(crate) fn write_sse_notification(
    stream: &mut TcpStream,
    notification: &Value,
    session: &str,
) -> Result<(), ()> {
    let json = serde_json::to_string(notification).map_err(|_| ())?;
    let body = format!("event: message\ndata: {json}\n\n");
    write_response(
        stream,
        200,
        Some("text/event-stream"),
        body.as_bytes(),
        Some(session),
    )
}

pub(crate) fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: Option<&str>,
    body: &[u8],
    session: Option<&str>,
) -> Result<(), ()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let mut response = format!(
        "HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(content_type) = content_type {
        response.push_str("Content-Type: ");
        response.push_str(content_type);
        response.push_str("\r\n");
    }
    if let Some(session) = session {
        response.push_str("Mcp-Session-Id: ");
        response.push_str(session);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    stream.write_all(response.as_bytes()).map_err(|_| ())?;
    stream.write_all(body).map_err(|_| ())?;
    stream.flush().map_err(|_| ())
}
