use super::*;

fn http_read_error(raw: &[u8]) -> HttpReadError {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    client.write_all(raw).unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    read_request(&mut server).unwrap_err()
}

fn http_read(raw: &[u8]) -> HttpRequest {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    client.write_all(raw).unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    read_request(&mut server).unwrap()
}

#[test]
fn schema42_mcp_http_failures_have_distinct_transport_causes() {
    assert_eq!(
        http_read_error(b"BROKEN\r\n\r\n").cause,
        "malformed_request"
    );
    let chunked = http_read(
        b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n3\r\n\":1\r\n1\r\n}\r\n0\r\n\r\n",
    );
    assert_eq!(chunked.body, br#"{"a":1}"#);
    assert_eq!(
        http_read_error(b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n").cause,
        "unsupported_transfer_encoding"
    );
    assert_eq!(
        http_read_error(
            b"POST /mcp HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        )
        .cause,
        "ambiguous_body_framing"
    );
    assert_eq!(
        http_read_error(b"POST /mcp HTTP/1.1\r\nContent-Length: 5\r\n\r\nab").cause,
        "early_eof"
    );
    let oversized_body = format!(
        "POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY_BYTES + 1
    );
    assert_eq!(
        http_read_error(oversized_body.as_bytes()).cause,
        "body_too_large"
    );

    let mut oversized_header = b"GET /mcp HTTP/1.1\r\nX-Test: ".to_vec();
    oversized_header.extend(std::iter::repeat_n(b'a', MAX_HEADER_BYTES + 1));
    assert_eq!(http_read_error(&oversized_header).cause, "header_too_large");

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let _client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    server.set_nonblocking(true).unwrap();
    let disconnected = read_request(&mut server).unwrap_err();
    assert_eq!(disconnected.cause, "connection_closed_before_request");
    assert!(!disconnected.respond);
}

#[test]
fn accepted_connection_waits_for_delayed_request_bytes() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let (mut server, _) = loop {
        match listener.accept() {
            Ok(connection) => break connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "listener did not accept client");
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("listener accept failed: {error}"),
        }
    };
    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        client
            .write_all(b"GET /mcp HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
    });

    configure_accepted_stream(&server).unwrap();
    let request = read_request(&mut server).expect("accepted connection waits for HTTP bytes");
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/mcp");
    writer.join().unwrap();
}

#[test]
fn schema42_http_400_response_is_unavailable_transport_not_runtime() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    write_http_diagnostic_error(
        &mut server,
        HttpReadError::new(400, "unsupported_transfer_encoding"),
    )
    .unwrap();
    drop(server);
    let response = parse_client_response(client.try_clone().unwrap());
    assert_eq!(response.status, 400);
    assert_eq!(response.body["error"]["error_code"], "Unavailable");
    assert_eq!(response.body["error"]["phase"], "transport");
    assert_eq!(
        response.body["error"]["cause"],
        "unsupported_transfer_encoding"
    );
    assert_eq!(response.body["error"]["http_status"], 400);
    let _ = client.shutdown(std::net::Shutdown::Both);
}

#[test]
fn schema42_public_mcp_http_failures_are_diagnostic_while_success_stays_empty() {
    for (status, diagnostic, error_code, cause) in [
        (
            400,
            mcp_invalid("session_id_required"),
            "InvalidRequest",
            "session_id_required",
        ),
        (
            404,
            mcp_unavailable("session_not_found"),
            "Unavailable",
            "session_not_found",
        ),
        (
            503,
            mcp_unavailable("server_stopping"),
            "Unavailable",
            "server_stopping",
        ),
    ] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        write_mcp_http_error(&mut server, status, diagnostic, None).unwrap();
        drop(server);
        let response = parse_client_response(client);
        assert_eq!(response.status, status);
        assert_eq!(response.body["error"]["error_code"], error_code);
        assert_eq!(response.body["error"]["phase"], "mcp");
        assert_eq!(response.body["error"]["cause"], cause);
        assert_eq!(response.body["error"]["http_status"], status);
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    write_empty(&mut server, 204, None).unwrap();
    drop(server);
    let response = parse_client_response(client);
    assert_eq!(response.status, 204);
    assert!(response.body.is_null());
}

#[test]
fn r1_transport_cancel_lookup_is_scoped_by_mcp_session() {
    let requests = RequestRegistry::default();
    let raw_id = RpcRequestId::Number(1);
    let session_a = McpSessionId::new("session-a");
    let session_b = McpSessionId::new("session-b");
    requests
        .register(
            RequestKey::new(session_a.clone(), raw_id.clone()),
            RequestCancellationTarget::Runtime(RpcRequestId::String("upstream-a".into())),
        )
        .unwrap();
    requests
        .register(
            RequestKey::new(session_b.clone(), raw_id.clone()),
            RequestCancellationTarget::Runtime(RpcRequestId::String("upstream-b".into())),
        )
        .unwrap();

    let selected_a =
        registered_request_for_transport_cancel(&requests, &session_a, &raw_id).unwrap();
    let selected_b =
        registered_request_for_transport_cancel(&requests, &session_b, &raw_id).unwrap();
    assert!(matches!(
        selected_a.cancellation,
        RequestCancellationTarget::Runtime(RpcRequestId::String(ref value)) if value == "upstream-a"
    ));
    assert!(matches!(
        selected_b.cancellation,
        RequestCancellationTarget::Runtime(RpcRequestId::String(ref value)) if value == "upstream-b"
    ));
}

#[test]
fn schema42_special_handler_abort_closes_request_diagnostics() {
    crate::diagnostics::reset_request_diagnostics_for_test();
    record_mcp_request_start("special-abort", "session-special", "task_control");
    assert!(
        finalize_special_handler_request("special-abort", "session-special", Err(())).is_err()
    );
    let events = crate::diagnostics::request_diagnostics_for_test();
    let end = events
        .iter()
        .find(|event| event.kind == crate::diagnostics::RequestDiagnosticKind::End)
        .expect("special handler abort terminal diagnostic");
    assert_eq!(end.outcome.as_deref(), Some("failed"));
    assert_eq!(end.error_code.as_deref(), Some("Unknown"));
    assert_eq!(end.phase.as_deref(), Some("mcp"));
    assert_eq!(end.cause.as_deref(), Some("special_handler_aborted"));
}

#[test]
fn schema43_response_diagnostics_finalize_after_transport_delivery() {
    use std::sync::atomic::{AtomicBool, Ordering};

    crate::diagnostics::reset_request_diagnostics_for_test();
    record_mcp_request_start("response-ok", "session-response", "filesystem");
    let delivered = AtomicBool::new(false);
    let result = stable_success(json!({"changed":true}), "done");
    assert!(
        finalize_response_diagnostic("response-ok", "session-response", Ok(()), || {
            delivered.store(true, Ordering::Release);
            record_mcp_request_result("response-ok", "session-response", &result);
        })
        .is_ok()
    );
    assert!(delivered.load(Ordering::Acquire));
    let events = crate::diagnostics::request_diagnostics_for_test();
    let success = events
        .iter()
        .find(|event| event.kind == crate::diagnostics::RequestDiagnosticKind::End)
        .expect("delivered response terminal diagnostic");
    assert_eq!(success.outcome.as_deref(), Some("success"));

    crate::diagnostics::reset_request_diagnostics_for_test();
    record_mcp_request_start("response-fail", "session-response", "filesystem");
    let delivered = AtomicBool::new(false);
    assert!(
        finalize_response_diagnostic("response-fail", "session-response", Err(()), || {
            delivered.store(true, Ordering::Release);
            record_mcp_request_result("response-fail", "session-response", &result);
        })
        .is_err()
    );
    assert!(!delivered.load(Ordering::Acquire));
    let events = crate::diagnostics::request_diagnostics_for_test();
    let failed = events
        .iter()
        .find(|event| event.kind == crate::diagnostics::RequestDiagnosticKind::End)
        .expect("failed response transport diagnostic");
    assert_eq!(failed.outcome.as_deref(), Some("failed"));
    assert_eq!(failed.phase.as_deref(), Some("transport"));
    assert_eq!(failed.cause.as_deref(), Some("response_write_failure"));
}
