#[test]
fn permission_transport_accepts_only_safe_request_ids_and_nonpersistent_decisions() {
    assert_eq!(validate_permission_request_id("perm_01-test"), Ok(()));
    assert_eq!(
        validate_permission_request_id("../other-session"),
        Err(OpenCodeError::InvalidPermissionRequestId)
    );
    assert_eq!(
        validate_permission_request_id(&"x".repeat(MAX_SESSION_ID_BYTES + 1)),
        Err(OpenCodeError::InvalidPermissionRequestId)
    );
    assert_eq!(OpenCodePermissionDecision::Once.as_str(), "once");
    assert_eq!(OpenCodePermissionDecision::Reject.as_str(), "reject");
}

#[cfg(any(unix, windows))]
#[test]
fn permission_transport_uses_pinned_session_routes_and_decision_body() {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    listener
        .set_nonblocking(true)
        .expect("make fake server accept bounded");
    let address = listener.local_addr().expect("fake server address");
    let captured = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for expected_status in [200, 200, 204] {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept permission request before deadline: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("make accepted fake-server socket blocking");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("set request timeout");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let (header_end, content_length) = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|index| index + 4)
                {
                    let headers = String::from_utf8(request[..header_end].to_vec())
                        .expect("HTTP headers are UTF-8");
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if request.len() >= header_end + content_length {
                        break (header_end, content_length);
                    }
                }
                let count = stream.read(&mut buffer).expect("read bounded request");
                assert_ne!(count, 0, "client closed before request completed");
                request.extend_from_slice(&buffer[..count]);
                assert!(request.len() <= MAX_REQUEST_BYTES + MAX_HEADER_BYTES);
            };
            let headers = String::from_utf8(request[..header_end].to_vec())
                .expect("HTTP headers are UTF-8");
            let request_line = headers
                .lines()
                .next()
                .expect("HTTP request line")
                .to_owned();
            let body = &request[header_end..header_end + content_length];
            requests.push((request_line, body.to_vec()));
            let response_body = if expected_status == 204 {
                String::new()
            } else if requests.len() == 1 {
                r#"{"data":[]}"#.to_owned()
            } else {
                r#"{"data":{"id":"perm_01","sessionID":"session-a"}}"#.to_owned()
            };
            let reason = if expected_status == 204 {
                "No Content"
            } else {
                "OK"
            };
            write!(
                stream,
                "HTTP/1.1 {expected_status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            )
            .expect("write fake permission response");
        }
        requests
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(15),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };

    assert_eq!(
        server.list_session_permissions("session-a"),
        Ok(serde_json::json!({"data": []}))
    );
    assert_eq!(
        server.get_session_permission("session-a", "perm_01"),
        Ok(serde_json::json!({
            "data": {"id": "perm_01", "sessionID": "session-a"}
        }))
    );
    assert_eq!(
        server.reply_session_permission(
            "session-a",
            "perm_01",
            OpenCodePermissionDecision::Once,
        ),
        Ok(())
    );
    assert_eq!(
        captured.join().expect("captured permission requests"),
        vec![
            (
                "GET /api/session/session-a/permission HTTP/1.1".to_owned(),
                Vec::new()
            ),
            (
                "GET /api/session/session-a/permission/perm_01 HTTP/1.1".to_owned(),
                Vec::new()
            ),
            (
                "POST /api/session/session-a/permission/perm_01/reply HTTP/1.1".to_owned(),
                br#"{"decision":"once"}"#.to_vec()
            )
        ]
    );
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[cfg(any(unix, windows))]
#[test]
fn permission_transport_timeout_after_dispatch_is_ambiguous_and_not_retried() {
    use std::{
        io::Read,
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    let address = listener.local_addr().expect("fake server address");
    let received = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept one reply request");
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("set bounded request read");
        let mut request = [0_u8; 4096];
        let count = stream.read(&mut request).expect("read dispatched reply");
        assert!(count > 0, "reply request reached the provider");
        assert!(
            String::from_utf8_lossy(&request[..count])
                .starts_with("POST /api/session/session-a/permission/perm_01/reply HTTP/1.1")
        );
        // Simulate a provider that received the decision but whose
        // acknowledgment is lost. The caller must reconcile; transport
        // must not silently issue a second decision.
        listener
            .set_nonblocking(true)
            .expect("check for an automatic retry without blocking");
        std::thread::sleep(Duration::from_millis(250));
        assert!(
            matches!(
                listener.accept(),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
            ),
            "ambiguous decision must not be automatically retried"
        );
        count
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_millis(50),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };

    assert_eq!(
        server.reply_session_permission(
            "session-a",
            "perm_01",
            OpenCodePermissionDecision::Once,
        ),
        Err(OpenCodeError::Timeout)
    );
    assert!(received.join().expect("fake provider received one request") > 0);
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[cfg(any(unix, windows))]
#[test]
fn permission_transport_closes_provider_denial_and_server_errors() {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    listener
        .set_nonblocking(true)
        .expect("make fake server accept bounded");
    let address = listener.local_addr().expect("fake server address");
    let captured = std::thread::spawn(move || {
        for status in [401_u16, 403, 500] {
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept permission request before deadline: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("make accepted fake-server socket blocking");
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .expect("set bounded request read");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let (header_end, content_length) = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|index| index + 4)
                {
                    let headers = String::from_utf8(request[..header_end].to_vec())
                        .expect("permission request headers are UTF-8");
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .expect("permission request content length");
                    if request.len() >= header_end + content_length {
                        break (header_end, content_length);
                    }
                }
                let count = stream
                    .read(&mut buffer)
                    .expect("read complete permission request");
                assert_ne!(count, 0, "provider request was closed early");
                request.extend_from_slice(&buffer[..count]);
            };
            assert!(header_end > 0 && content_length > 0);
            let reason = match status {
                401 => "Unauthorized",
                403 => "Forbidden",
                _ => "Internal Server Error",
            };
            // The body intentionally contains a secret-like provider
            // detail; the transport error must not preserve or expose it.
            write!(
                stream,
                "HTTP/1.1 {status} {reason}\r\nContent-Length: 22\r\nConnection: close\r\n\r\nprovider-secret-detail"
            )
            .expect("send bounded error response");
        }
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(10),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };

    for (status, expected) in [
        (401, OpenCodeError::Unauthorized),
        (403, OpenCodeError::Unauthorized),
        (500, OpenCodeError::HttpStatus(500)),
    ] {
        let result = server.reply_session_permission(
            "session-a",
            "perm_01",
            OpenCodePermissionDecision::Once,
        );
        assert_eq!(result, Err(expected), "HTTP status {status}");
        assert!(!format!("{result:?}").contains("provider-secret-detail"));
    }
    captured.join().expect("captured provider error responses");
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[test]
fn qualified_protocols_use_their_exact_server_auth_and_readiness_contracts() {
    assert_eq!(
        OpenCodeServerProtocol::V2_0_26.server_username(),
        "litecowork"
    );
    assert_eq!(
        OpenCodeServerProtocol::V2_0_26.readiness_path(),
        "/api/health"
    );
    assert!(OpenCodeServerProtocol::V2_0_26.readiness_response_matches(
        41,
        200,
        br#"{"data":{"healthy":true}}"#
    ));

    assert_eq!(
        OpenCodeServerProtocol::for_cli_version("2.0.26"),
        Some(OpenCodeServerProtocol::V2_0_26)
    );
    assert_eq!(
        OpenCodeServerProtocol::for_cli_version("2.0.28"),
        Some(OpenCodeServerProtocol::V2_0_28)
    );
    assert_eq!(
        OpenCodeServerProtocol::for_cli_version("2.0.32"),
        Some(OpenCodeServerProtocol::V2_0_32)
    );
    assert_eq!(
        OpenCodeServerProtocol::for_cli_version("2.0.33"),
        Some(OpenCodeServerProtocol::V2_0_32)
    );
    assert_eq!(
        OpenCodeServerProtocol::for_cli_version("2.1.0"),
        Some(OpenCodeServerProtocol::V2_0_32)
    );
    assert_eq!(OpenCodeServerProtocol::for_cli_version("2.0.31"), None);
    assert_eq!(OpenCodeServerProtocol::for_cli_version("3.0.0"), None);

    let current = OpenCodeServerProtocol::V2_0_28;
    assert_eq!(current.server_username(), "opencode");
    assert_eq!(current.readiness_path(), "/api/info");
    let server_info = br#"{"version":"2.0.28","pid":41,"paths":{"directory":"private"}}"#;
    assert!(current.readiness_response_matches(41, 200, server_info));
    assert!(!current.readiness_response_matches(42, 200, server_info));
    assert!(!current.readiness_response_matches(41, 200, br#"{"version":"2.0.29","pid":41}"#));
    assert!(!current.readiness_response_matches(41, 401, server_info));
    assert!(!current.readiness_response_matches(41, 200, b"not json"));

    let installed = OpenCodeServerProtocol::V2_0_32;
    assert_eq!(installed.server_username(), "opencode");
    assert_eq!(installed.readiness_path(), "/api/info");
    let installed_info = br#"{"version":"2.0.32","pid":91,"paths":{"directory":"private"}}"#;
    let newer_v2_info = br#"{"version":"2.1.0","pid":91,"paths":{"directory":"private"}}"#;
    assert!(installed.readiness_response_matches(91, 200, installed_info));
    assert!(installed.readiness_response_matches(91, 200, newer_v2_info));
    assert!(!installed.readiness_response_matches(92, 200, installed_info));
    assert!(!installed.readiness_response_matches(
        91,
        200,
        br#"{"version":"2.0.31","pid":91}"#
    ));
    assert!(!installed.readiness_response_matches(91, 401, installed_info));
}

#[test]
fn accepts_documented_native_server_listening_markers() {
    assert_eq!(
        parse_server_listening_line(b"opencode server listening on http://127.0.0.1:4096"),
        Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4096))),
    );
    assert_eq!(
        parse_server_listening_line(b"server listening on http://127.0.0.1:4096"),
        Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4096))),
    );
}

#[test]
fn rejects_unexpected_or_non_loopback_startup_addresses() {
    assert_eq!(
        parse_server_listening_line(b"server listening on http://0.0.0.0:4096"),
        None,
    );
    assert_eq!(
        parse_server_listening_line(b"server listening on https://127.0.0.1:4096"),
        None,
    );
    assert_eq!(parse_server_listening_line(b"ready"), None);
}

#[test]
fn server_configuration_bounds_startup_and_request_timeouts() {
    let config = test_server_config();
    assert!(config.is_valid());

    let mut zero_timeout = test_server_config();
    zero_timeout.request_timeout = Duration::ZERO;
    assert!(!zero_timeout.is_valid());

    let mut excessive_timeout = test_server_config();
    excessive_timeout.startup_timeout = Duration::from_secs(61);
    assert!(!excessive_timeout.is_valid());
}

#[test]
fn server_configuration_requires_absolute_paths_on_the_current_platform() {
    let mut relative_executable = test_server_config();
    relative_executable.executable = PathBuf::from("opencode");
    assert!(!relative_executable.is_valid());

    let mut relative_workspace = test_server_config();
    relative_workspace.working_directory = PathBuf::from("workspace");
    assert!(!relative_workspace.is_valid());
}

#[test]
fn response_content_length_is_bounded_before_body_allocation() {
    assert!(!response_exceeds_limit(
        MAX_RESPONSE_BYTES as u64,
        MAX_RESPONSE_BYTES
    ));
    assert!(response_exceeds_limit(
        (MAX_RESPONSE_BYTES + 1) as u64,
        MAX_RESPONSE_BYTES
    ));
}

#[cfg(any(unix, windows))]
#[test]
fn opencode_session_creation_sends_each_explicit_workspace_location() {
    use serde_json::Value;
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };

    let first_workspace = tempfile::tempdir().expect("first Workspace directory");
    let second_workspace = tempfile::tempdir().expect("second Workspace directory");
    let first_path = first_workspace
        .path()
        .canonicalize()
        .expect("canonical path");
    let second_path = second_workspace
        .path()
        .canonicalize()
        .expect("canonical path");
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    listener
        .set_nonblocking(true)
        .expect("make fake server accept bounded");
    let address = listener.local_addr().expect("fake server address");
    let captured = std::thread::spawn(move || {
        let mut locations = Vec::new();
        for session_id in ["session-first", "session-second"] {
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept session request before deadline: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("make fake-server socket blocking");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("set request timeout");
            let mut request = Vec::new();
            let (header_end, content_length) = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|index| index + 4)
                {
                    let headers = String::from_utf8(request[..header_end].to_vec())
                        .expect("HTTP headers are UTF-8");
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .expect("request content length");
                    if request.len() >= header_end + content_length {
                        break (header_end, content_length);
                    }
                }
                let mut buffer = [0_u8; 4096];
                let count = stream.read(&mut buffer).expect("read request");
                assert_ne!(count, 0, "client closed before completing request");
                request.extend_from_slice(&buffer[..count]);
            };
            let headers = String::from_utf8(request[..header_end].to_vec())
                .expect("HTTP headers are UTF-8");
            assert!(headers.starts_with("POST /api/session HTTP/1.1"));
            let body = serde_json::from_slice::<Value>(
                &request[header_end..header_end + content_length],
            )
            .expect("session creation body");
            locations.push(body["location"]["directory"].as_str().unwrap().to_owned());
            let response_body = format!(r#"{{"data":{{"id":"{session_id}"}}}}"#);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            )
            .expect("write fake session response");
        }
        locations
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        process_identity_ref: super::super::process_identity::capture(&child)
            .expect("capture disposable child identity"),
        child,
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(2),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };

    assert_eq!(
        server.create_session(None, &first_path),
        Ok("session-first".to_owned())
    );
    assert_eq!(
        server.create_session(None, &second_path),
        Ok("session-second".to_owned())
    );
    assert_eq!(
        captured.join().expect("captured session requests"),
        vec![
            first_path.to_str().unwrap().to_owned(),
            second_path.to_str().unwrap().to_owned()
        ]
    );
    let process_identity_ref = server.process_identity_ref();
    assert!(process_identity_ref.starts_with("lcproc:v1:"));
    let identity: serde_json::Value = serde_json::from_str(
        process_identity_ref
            .strip_prefix("lcproc:v1:")
            .expect("versioned local identity"),
    )
    .expect("opaque process identity is valid JSON");
    assert_eq!(identity["pid"], server.child.id());
    assert!(process_identity_ref.len() <= 512);
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[cfg(any(unix, windows))]
#[test]
fn conversation_turn_subscribes_before_dispatching_prompt() {
    use serde_json::{Value, json};
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };
    use storage_core::conversation::{ConversationContextMessage, ConversationContextPackage};

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    listener
        .set_nonblocking(true)
        .expect("make fake server accept bounded");
    let address = listener.local_addr().expect("fake server address");
    let captured = std::thread::spawn(move || {
        let mut request_lines = Vec::new();
        for index in 0..2 {
            let deadline = Instant::now() + Duration::from_secs(15);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept ordered request before deadline: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("make fake-server socket blocking");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("set request read timeout");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let header_end = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|offset| offset + 4)
                {
                    break header_end;
                }
                let count = stream.read(&mut buffer).expect("read request headers");
                assert_ne!(count, 0, "client closed before sending request headers");
                request.extend_from_slice(&buffer[..count]);
            };
            let headers = String::from_utf8(request[..header_end].to_vec())
                .expect("HTTP headers are UTF-8");
            let request_line = headers.lines().next().expect("request line").to_owned();
            request_lines.push(request_line);
            if index == 0 {
                assert!(headers.contains("Accept: text/event-stream"));
                assert!(
                    headers.contains("Connection: keep-alive"),
                    "SSE subscribe must request keep-alive, got: {headers}"
                );
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n",
                    )
                    .expect("accept event subscription before prompt");
                // Keep the event response open while the second request is
                // accepted, matching the long-lived volatile feed.
                let (mut prompt, _) = loop {
                    match listener.accept() {
                        Ok(accepted) => break accepted,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("accept prompt after event subscription: {error}"),
                    }
                };
                prompt
                    .set_nonblocking(false)
                    .expect("make prompt socket blocking");
                prompt
                    .set_read_timeout(Some(Duration::from_secs(15)))
                    .expect("set prompt read timeout");
                let mut prompt_request = Vec::new();
                let (header_end, content_length) = loop {
                    if let Some(header_end) = prompt_request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|offset| offset + 4)
                    {
                        let headers = String::from_utf8(prompt_request[..header_end].to_vec())
                            .expect("prompt headers are UTF-8");
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .expect("prompt content length");
                        if prompt_request.len() >= header_end + content_length {
                            break (header_end, content_length);
                        }
                    }
                    let count = prompt.read(&mut buffer).expect("read prompt request");
                    assert_ne!(count, 0, "client closed before sending prompt");
                    prompt_request.extend_from_slice(&buffer[..count]);
                };
                let prompt_headers = String::from_utf8(prompt_request[..header_end].to_vec())
                    .expect("prompt headers are UTF-8");
                request_lines.push(
                    prompt_headers
                        .lines()
                        .next()
                        .expect("prompt request line")
                        .to_owned(),
                );
                let body = serde_json::from_slice::<Value>(
                    &prompt_request[header_end..header_end + content_length],
                )
                .expect("prompt JSON body");
                assert_eq!(body["id"], "msg_test_one");
                assert!(
                    body["text"]
                        .as_str()
                        .unwrap()
                        .contains("Please summarize.")
                );
                prompt
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 68\r\nConnection: close\r\n\r\n{\"data\":{\"id\":\"msg_test_one\",\"sessionID\":\"session-a\",\"type\":\"user\"}}")
                    .expect("acknowledge prompt");
                drop(prompt);
                drop(stream);
                break;
            }
        }
        request_lines
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(15),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };
    let message = ConversationContextMessage {
        message_id: "user-one".to_owned(),
        role: "USER".to_owned(),
        turn_id: Some("turn-one".to_owned()),
        source_agent_binding_id: None,
        content: json!([{"kind":"TEXT","text":"Please summarize."}]),
        resource_refs: json!([]),
        created_at: "2026-10-25T12:00:00Z".to_owned(),
    };
    let context = ConversationContextPackage {
        conversation_id: "conversation-one".to_owned(),
        target_agent_binding_id: "binding-a".to_owned(),
        through_message_id: "user-one".to_owned(),
        omitted_message_count: 0,
        messages: vec![message],
    };

    let event_stream = server
        .subscribe_before_sending_conversation_context("session-a", "msg_test_one", &context)
        .expect("event stream is established before prompt dispatch");
    assert_eq!(
        captured
            .join()
            .expect("capture ordered event and prompt requests"),
        vec![
            "GET /api/event HTTP/1.1".to_owned(),
            "POST /api/session/session-a/prompt HTTP/1.1".to_owned(),
        ]
    );
    drop(event_stream);
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[cfg(any(unix, windows))]
#[test]
fn session_log_recovery_uses_pinned_v2_route_and_five_second_cap() {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    listener
        .set_nonblocking(true)
        .expect("make fake server accept bounded");
    let address = listener.local_addr().expect("fake server address");
    let captured = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(accepted) => break accepted,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept session log request before deadline: {error}"),
            }
        };
        stream
            .set_nonblocking(false)
            .expect("use blocking request read after accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .expect("bound request read");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        let header_end = loop {
            if let Some(end) = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|offset| offset + 4)
            {
                break end;
            }
            let count = stream.read(&mut buffer).expect("read session log request");
            assert_ne!(count, 0, "client closed before session log request");
            request.extend_from_slice(&buffer[..count]);
        };
        let headers = String::from_utf8(request[..header_end].to_vec())
            .expect("session log headers are UTF-8");
        let request_line = headers.lines().next().unwrap_or_default().to_owned();
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n",
            )
            .expect("accept pinned session log stream");
        request_line
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(15),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };

    let stream = server
        .subscribe_session_log("session-a", Duration::from_secs(5))
        .expect("open v2.0.32 recovery log");
    drop(stream);
    assert_eq!(
        captured.join().expect("capture recovery request"),
        "GET /api/experimental/session/session-a/log?after=0&follow=true HTTP/1.1"
    );
    assert!(matches!(
        server.subscribe_session_log("session-a", Duration::from_secs(6)),
        Err(OpenCodeError::InvalidConfiguration)
    ));
    server.protocol = OpenCodeServerProtocol::V2_0_28;
    assert!(matches!(
        server.subscribe_session_log("session-a", Duration::from_secs(1)),
        Err(OpenCodeError::InvalidConfiguration)
    ));
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[cfg(any(unix, windows))]
#[test]
fn prompt_receipt_with_foreign_message_identity_is_rejected() {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    let address = listener.local_addr().expect("fake server address");
    let response_body = br#"{"data":{"id":"msg_other","sessionID":"session-a","type":"user"}}"#;
    let response_content_length = response_body.len();
    let captured = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept one prompt");
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .expect("bound request read");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            if let Some(header_end) = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|index| index + 4)
            {
                let headers = String::from_utf8(request[..header_end].to_vec())
                    .expect("prompt headers are UTF-8");
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .expect("prompt content length");
                if request.len() >= header_end + content_length {
                    break header_end;
                }
            }
            let count = stream
                .read(&mut buffer)
                .expect("read complete prompt request");
            assert_ne!(count, 0, "prompt request was closed early");
            request.extend_from_slice(&buffer[..count]);
        };
        let request_line = String::from_utf8(request[..header_end].to_vec())
            .expect("prompt request headers")
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {response_content_length}\r\nConnection: close\r\n\r\n"
        )
        .expect("write mismatched prompt receipt headers");
        stream
            .write_all(response_body)
            .expect("write mismatched prompt receipt");
        request_line
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(15),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };

    let result = server.send_message_async("session-a", "msg_expected", "hello", None);
    assert_eq!(
        captured.join().expect("capture prompt request"),
        "POST /api/session/session-a/prompt HTTP/1.1"
    );
    assert_eq!(result, Err(OpenCodeError::InvalidResponse));
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

#[cfg(any(unix, windows))]
#[test]
fn conversation_turn_does_not_dispatch_when_event_subscription_fails() {
    use serde_json::json;
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddrV4, TcpListener},
        process::{Command, Stdio},
    };
    use storage_core::conversation::{ConversationContextMessage, ConversationContextPackage};

    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind local fake OpenCode server");
    listener
        .set_nonblocking(true)
        .expect("make fake server accept bounded");
    let address = listener.local_addr().expect("fake server address");
    let captured = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(accepted) => break accepted,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept event subscription before deadline: {error}"),
            }
        };
        stream
            .set_nonblocking(false)
            .expect("make fake-server socket blocking");
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .expect("set subscription request timeout");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            if let Some(header_end) = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|offset| offset + 4)
            {
                break header_end;
            }
            let count = stream.read(&mut buffer).expect("read subscription request");
            assert_ne!(count, 0, "client closed before subscription request");
            request.extend_from_slice(&buffer[..count]);
        };
        let headers = String::from_utf8(request[..header_end].to_vec())
            .expect("subscription headers are UTF-8");
        assert!(headers.contains("Accept: text/event-stream"));
        let request_line = headers.lines().next().expect("request line").to_owned();
        stream
            .write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .expect("reject event subscription");
        drop(stream);

        // Give an incorrect implementation a chance to issue the prompt;
        // only the event subscription request is expected in this window.
        let prompt_deadline = Instant::now() + Duration::from_millis(300);
        loop {
            match listener.accept() {
                Ok((mut unexpected, _)) => {
                    unexpected
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .expect("bound unexpected request read");
                    let mut bytes = [0_u8; 256];
                    let count = unexpected
                        .read(&mut bytes)
                        .expect("read unexpected follow-up request");
                    let unexpected_line = String::from_utf8_lossy(&bytes[..count])
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    return vec![request_line, unexpected_line];
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < prompt_deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    return vec![request_line];
                }
                Err(error) => panic!("observe prompt after subscription failure: {error}"),
            }
        }
    });

    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = AgentChild::spawn(command).expect("spawn disposable child");
    child.resume().expect("resume disposable child");
    let mut server = OpenCodeServer {
        child,
        process_identity_ref: String::new(),
        address,
        password: b"test-password".to_vec(),
        request_timeout: Duration::from_secs(15),
        stopped: false,
        protocol: OpenCodeServerProtocol::V2_0_32,
        working_directory: std::env::temp_dir(),
    };
    let context = ConversationContextPackage {
        conversation_id: "conversation-one".to_owned(),
        target_agent_binding_id: "binding-a".to_owned(),
        through_message_id: "user-one".to_owned(),
        omitted_message_count: 0,
        messages: vec![ConversationContextMessage {
            message_id: "user-one".to_owned(),
            role: "USER".to_owned(),
            turn_id: Some("turn-one".to_owned()),
            source_agent_binding_id: None,
            content: json!([{"kind":"TEXT","text":"Please summarize."}]),
            resource_refs: json!([]),
            created_at: "2026-10-25T12:00:00Z".to_owned(),
        }],
    };

    assert!(
        server
            .subscribe_before_sending_conversation_context(
                "session-a",
                "msg_test_one",
                &context
            )
            .is_err()
    );
    assert_eq!(
        captured
            .join()
            .expect("capture requests after rejected subscription"),
        vec!["GET /api/event HTTP/1.1".to_owned()]
    );
    assert_eq!(server.stop(), OpenCodeProcessState::Exited);
}

