/// Consume the child's bounded startup output. Only a documented listening
/// marker is sent to the startup waiter; all later output is discarded.
fn drain_startup_output<R: Read>(
    mut reader: R,
    startup: SyncSender<Result<SocketAddr, OpenCodeError>>,
) {
    let mut announced = false;
    let mut total = 0_usize;
    let mut line = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => {
                if !announced {
                    let _ = startup.send(Err(OpenCodeError::StartupOutputClosed));
                }
                return;
            }
            Ok(count) => count,
            Err(_) => {
                if !announced {
                    let _ = startup.send(Err(OpenCodeError::Io));
                }
                return;
            }
        };
        if announced {
            continue;
        }
        for byte in &buffer[..count] {
            total = total.saturating_add(1);
            if total > MAX_STARTUP_OUTPUT_BYTES || line.len() >= MAX_STARTUP_LINE_BYTES {
                let _ = startup.send(Err(OpenCodeError::StartupOutputTooLarge));
                return;
            }
            if *byte == b'\n' {
                if let Some(address) = parse_server_listening_line(&line) {
                    announced = true;
                    let _ = startup.send(Ok(address));
                    line.clear();
                    break;
                }
                line.clear();
            } else if *byte != b'\r' {
                line.push(*byte);
            }
        }
    }
}

fn parse_server_listening_line(line: &[u8]) -> Option<SocketAddr> {
    let line = std::str::from_utf8(line).ok()?;
    let address = line
        .strip_prefix("opencode server listening on ")
        .or_else(|| line.strip_prefix("server listening on "))?;
    let address = address.strip_prefix("http://")?;
    let socket = address.parse::<SocketAddr>().ok()?;
    if socket.ip().is_loopback() && socket.port() != 0 {
        Some(socket)
    } else {
        None
    }
}

impl Drop for OpenCodeServer {
    fn drop(&mut self) {
        let _ = self.stop();
        self.password.fill(0);
    }
}

pub(crate) struct OpenCodeEventStream {
    body: BodyStream,
    line: Vec<u8>,
    event_data: Vec<u8>,
    event_type: Option<String>,
    event_id: Option<String>,
}

#[derive(Debug)]
pub(crate) struct OpenCodeEvent {
    pub event_type: Option<String>,
    pub event_id: Option<String>,
    /// Parsed native JSON remains an untrusted, in-memory observation. Do not
    /// log, persist, or treat it as an Effect/Evidence/authorization record.
    pub data: Value,
}

impl OpenCodeEventStream {
    /// Waits up to `timeout` total for one complete SSE event. Heartbeats without
    /// data are skipped. Individual lines and assembled event payloads are
    /// size-limited before JSON parsing.
    pub(crate) fn next_event(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<OpenCodeEvent>, OpenCodeError> {
        if timeout.is_zero() || timeout > Duration::from_secs(60) {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        let deadline = Instant::now() + timeout;
        self.body.operation_deadline = Some(deadline);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            // Retain a partial line if the socket timeout lands mid-frame;
            // the next call resumes parsing that same SSE line.
            let line_read = match read_body_line(&mut self.body, &mut self.line, MAX_SSE_LINE_BYTES)
            {
                Ok(read) => read,
                Err(OpenCodeError::Timeout) => return Ok(None),
                Err(error) => return Err(error),
            };
            if !line_read {
                return Err(OpenCodeError::StreamClosed);
            }
            if self.line.ends_with(b"\r") {
                self.line.pop();
            }
            if self.line.is_empty() {
                self.line.clear();
                if self.event_data.is_empty() {
                    self.event_type = None;
                    self.event_id = None;
                    continue;
                }
                if self.event_data.last() == Some(&b'\n') {
                    self.event_data.pop();
                }
                let data = match serde_json::from_slice(&self.event_data) {
                    Ok(data) => data,
                    Err(_) => {
                        self.event_data.clear();
                        self.event_type = None;
                        self.event_id = None;
                        return Err(OpenCodeError::InvalidResponse);
                    }
                };
                self.event_data.clear();
                return Ok(Some(OpenCodeEvent {
                    event_type: self.event_type.take(),
                    event_id: self.event_id.take(),
                    data,
                }));
            }
            if self.line.first() == Some(&b':') {
                self.line.clear();
                continue;
            }
            let Some(colon) = self.line.iter().position(|byte| *byte == b':') else {
                self.line.clear();
                continue;
            };
            let field = &self.line[..colon];
            let value_start = if self.line.get(colon + 1) == Some(&b' ') {
                colon + 2
            } else {
                colon + 1
            };
            let value = &self.line[value_start..];
            match field {
                b"data" => {
                    if self.event_data.len().saturating_add(value.len() + 1) > MAX_SSE_EVENT_BYTES {
                        return Err(OpenCodeError::ResponseTooLarge);
                    }
                    self.event_data.extend_from_slice(value);
                    self.event_data.push(b'\n');
                }
                b"event" => self.event_type = Some(String::from_utf8_lossy(value).into_owned()),
                b"id" if !value.contains(&0) => {
                    self.event_id = Some(String::from_utf8_lossy(value).into_owned())
                }
                _ => {}
            }
            self.line.clear();
        }
    }
}

fn validate_session_id(id: &str) -> Result<(), OpenCodeError> {
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_BYTES
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(OpenCodeError::InvalidSessionId);
    }
    Ok(())
}

fn validate_permission_request_id(id: &str) -> Result<(), OpenCodeError> {
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_BYTES
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(OpenCodeError::InvalidPermissionRequestId);
    }
    Ok(())
}

fn valid_message_id(id: &str) -> bool {
    let Some(suffix) = id.strip_prefix("msg_") else {
        return false;
    };
    !suffix.is_empty()
        && id.len() <= MAX_SESSION_ID_BYTES
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_option(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

struct HttpResponse {
    status: u16,
    headers: std::collections::HashMap<String, String>,
    body: Vec<u8>,
    body_stream: BodyStream,
}

struct BodyStream {
    reader: BufReader<TcpStream>,
    chunked: bool,
    content_length: Option<u64>,
    chunk_remaining: usize,
    chunk_terminator_progress: u8,
    chunk_header: Vec<u8>,
    chunk_trailers: bool,
    chunk_trailer_bytes: usize,
    chunk_trailer_count: usize,
    operation_deadline: Option<Instant>,
    finished: bool,
}

impl BodyStream {
    fn read_network(&mut self, output: &mut [u8]) -> Result<usize, OpenCodeError> {
        if let Some(deadline) = self.operation_deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(OpenCodeError::Timeout);
            }
            self.reader
                .get_ref()
                .set_read_timeout(Some(remaining))
                .map_err(|_| OpenCodeError::Io)?;
        }
        self.reader.read(output).map_err(map_read_error)
    }

    fn read_body(&mut self, out: &mut [u8]) -> Result<usize, OpenCodeError> {
        if out.is_empty() || self.finished {
            return Ok(0);
        }
        if self.chunked {
            if self.chunk_remaining == 0 {
                self.consume_chunk_terminator()?;
                if self.read_chunk_header()? == 0 {
                    self.finished = true;
                    return Ok(0);
                }
            }
            let take = out.len().min(self.chunk_remaining);
            let count = self.read_network(&mut out[..take])?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            self.chunk_remaining -= count;
            if self.chunk_remaining == 0 {
                self.chunk_terminator_progress = 0;
            }
            return Ok(count);
        }
        if let Some(remaining) = self.content_length {
            if remaining == 0 {
                self.finished = true;
                return Ok(0);
            }
            let take = usize::try_from(remaining.min(out.len() as u64)).unwrap_or(out.len());
            let count = self.read_network(&mut out[..take])?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            self.content_length = Some(remaining - count as u64);
            return Ok(count);
        }
        self.read_network(out)
    }

    fn read_chunk_header(&mut self) -> Result<usize, OpenCodeError> {
        loop {
            let mut byte = [0_u8; 1];
            let count = self.read_network(&mut byte)?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            if self.chunk_header.len() >= 4096 {
                return Err(OpenCodeError::ResponseTooLarge);
            }
            self.chunk_header.push(byte[0]);
            if byte[0] != b'\n' {
                continue;
            }
            let line = std::mem::take(&mut self.chunk_header);
            if self.chunk_trailers {
                self.chunk_trailer_bytes = self.chunk_trailer_bytes.saturating_add(line.len());
                self.chunk_trailer_count = self.chunk_trailer_count.saturating_add(1);
                if self.chunk_trailer_bytes > 8192 || self.chunk_trailer_count > 32 {
                    return Err(OpenCodeError::ResponseTooLarge);
                }
                if line == b"\r\n" {
                    return Ok(0);
                }
                continue;
            }
            if line.len() > 128 {
                return Err(OpenCodeError::ResponseTooLarge);
            }
            let line = std::str::from_utf8(&line).map_err(|_| OpenCodeError::InvalidResponse)?;
            let digits = line
                .trim()
                .split(';')
                .next()
                .ok_or(OpenCodeError::InvalidResponse)?;
            let size =
                usize::from_str_radix(digits, 16).map_err(|_| OpenCodeError::InvalidResponse)?;
            if size > MAX_RESPONSE_BYTES {
                return Err(OpenCodeError::ResponseTooLarge);
            }
            if size == 0 {
                self.chunk_trailers = true;
                continue;
            }
            self.chunk_remaining = size;
            return Ok(size);
        }
    }

    fn consume_chunk_terminator(&mut self) -> Result<(), OpenCodeError> {
        const TERMINATOR: [u8; 2] = *b"\r\n";
        while self.chunk_terminator_progress < 2 {
            let mut byte = [0_u8; 1];
            let count = self.read_network(&mut byte)?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            let expected = TERMINATOR[self.chunk_terminator_progress as usize];
            if byte[0] == expected {
                self.chunk_terminator_progress += 1;
                continue;
            }
            // OpenCode v2.0.32's `/api/event` feed sometimes omits the chunk
            // CRLF and immediately emits the next hex size (observed as ASCII
            // '7' at progress 0 → InvalidResponse mid-turn). Accept LF-only
            // terminators, and treat a hex-size digit at progress 0 as the
            // start of the next chunk header.
            if self.chunk_terminator_progress == 0 && byte[0] == b'\n' {
                break;
            }
            if self.chunk_terminator_progress == 0
                && (byte[0].is_ascii_hexdigit() || byte[0] == b':')
            {
                self.chunk_header.push(byte[0]);
                break;
            }
            if self.chunk_terminator_progress == 1 && byte[0] == b'\n' {
                // Lone CR already consumed; LF completes an unusual CRLF.
                break;
            }
            eprintln!(
                "{}",
                serde_json::json!({
                    "event": "opencode.sse.chunk_terminator_invalid",
                    "count": count,
                    "byte": byte[0],
                    "progress": self.chunk_terminator_progress,
                })
            );
            return Err(OpenCodeError::InvalidResponse);
        }
        self.chunk_terminator_progress = 0;
        Ok(())
    }
}

struct RequestOptions<'a> {
    address: SocketAddr,
    method: &'a str,
    path: &'a str,
    authorization: &'a str,
    body: Option<&'a [u8]>,
    accept: &'a str,
    stream_body: bool,
    max_response_bytes: usize,
    deadline: Instant,
}

fn write_request(
    mut stream: TcpStream,
    request: RequestOptions<'_>,
) -> Result<HttpResponse, OpenCodeError> {
    let RequestOptions {
        address,
        method,
        path,
        authorization,
        body,
        accept,
        stream_body,
        max_response_bytes,
        deadline,
    } = request;
    if !path.starts_with('/')
        || path.chars().any(|c| matches!(c, '\r' | '\n' | ' '))
        || !valid_option(authorization, 256)
        || max_response_bytes == 0
        || max_response_bytes > MAX_RESPONSE_BYTES
    {
        return Err(OpenCodeError::InvalidConfiguration);
    }
    let body = body.unwrap_or_default();
    if body.len() > MAX_REQUEST_BYTES {
        return Err(OpenCodeError::RequestTooLarge);
    }
    // Volatile SSE feeds (`stream_body`) must request keep-alive. OpenCode
    // v2.0.32 answers `/api/event` with `Keep-Alive: timeout=5`; a client
    // `Connection: close` lets the server tear the chunked body down before
    // session.execution.* arrives, which the drive loop reports as Transport.
    let connection = if stream_body { "keep-alive" } else { "close" };
    let content_type = if stream_body {
        "text/event-stream"
    } else {
        "application/json"
    };
    let header = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: {authorization}\r\nAccept: {accept}\r\nContent-Type: {content_type}\r\nConnection: {connection}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .map_err(|_| OpenCodeError::Io)?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|_| OpenCodeError::Io)?;
    }
    stream.flush().map_err(|_| OpenCodeError::Io)?;

    let mut reader = BufReader::new(stream);
    let mut status_line = Vec::new();
    if !read_bounded_line(&mut reader, &mut status_line, 4096, deadline)? {
        return Err(OpenCodeError::InvalidResponse);
    }
    let status_text =
        std::str::from_utf8(&status_line).map_err(|_| OpenCodeError::InvalidResponse)?;
    let mut parts = status_text.split_whitespace();
    if !parts
        .next()
        .is_some_and(|version| version.starts_with("HTTP/1."))
    {
        return Err(OpenCodeError::InvalidResponse);
    }
    let status = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(OpenCodeError::InvalidResponse)?;

    let mut headers = std::collections::HashMap::new();
    let mut header_bytes = status_line.len();
    loop {
        let mut line = Vec::new();
        if !read_bounded_line(&mut reader, &mut line, 8192, deadline)? {
            return Err(OpenCodeError::InvalidResponse);
        }
        header_bytes = header_bytes.saturating_add(line.len());
        if header_bytes > MAX_HEADER_BYTES {
            return Err(OpenCodeError::ResponseTooLarge);
        }
        if line == b"\r\n" {
            break;
        }
        let line = std::str::from_utf8(&line).map_err(|_| OpenCodeError::InvalidResponse)?;
        let Some((name, value)) = line.trim_end_matches(['\r', '\n']).split_once(':') else {
            return Err(OpenCodeError::InvalidResponse);
        };
        let key = name.trim().to_ascii_lowercase();
        let value = value.trim().to_owned();
        if key.is_empty() || headers.insert(key, value).is_some() {
            return Err(OpenCodeError::InvalidResponse);
        }
    }
    let transfer_encoding = headers.get("transfer-encoding");
    let content_length = headers
        .get("content-length")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| OpenCodeError::InvalidResponse)
        })
        .transpose()?;
    if transfer_encoding.is_some() && content_length.is_some() {
        return Err(OpenCodeError::InvalidHttpFraming);
    }
    let chunked = match transfer_encoding {
        None => false,
        Some(value) if value.trim().eq_ignore_ascii_case("chunked") => true,
        // This transport implements only a single chunked coding. Reject lists
        // and all other codings instead of treating a trailing `chunked` token
        // as if earlier transfer codings had already been decoded.
        Some(_) => return Err(OpenCodeError::InvalidHttpFraming),
    };
    if content_length.is_some_and(|length| response_exceeds_limit(length, max_response_bytes)) {
        return Err(OpenCodeError::ResponseTooLarge);
    }
    let mut body_stream = BodyStream {
        reader,
        chunked,
        content_length,
        chunk_remaining: 0,
        chunk_terminator_progress: 2,
        chunk_header: Vec::new(),
        chunk_trailers: false,
        chunk_trailer_bytes: 0,
        chunk_trailer_count: 0,
        operation_deadline: (!stream_body).then_some(deadline),
        finished: false,
    };
    let mut response_body = Vec::new();
    while !stream_body && response_body.len() <= max_response_bytes {
        let remaining = max_response_bytes + 1 - response_body.len();
        let mut buffer = vec![0_u8; remaining.min(16 * 1024)];
        let count = body_stream.read_body(&mut buffer)?;
        if count == 0 {
            break;
        }
        response_body.extend_from_slice(&buffer[..count]);
    }
    if response_body.len() > max_response_bytes {
        return Err(OpenCodeError::ResponseTooLarge);
    }
    Ok(HttpResponse {
        status,
        headers,
        body: response_body,
        body_stream,
    })
}

fn connect(address: SocketAddr, timeout: Duration) -> Result<TcpStream, OpenCodeError> {
    TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => OpenCodeError::Timeout,
            _ => OpenCodeError::ConnectFailed,
        })
        .and_then(|stream| {
            stream
                .set_read_timeout(Some(timeout))
                .map_err(|_| OpenCodeError::Io)?;
            stream
                .set_write_timeout(Some(timeout))
                .map_err(|_| OpenCodeError::Io)?;
            Ok(stream)
        })
}

fn response_json(response: HttpResponse) -> Result<Value, OpenCodeError> {
    parse_json_response(&response.body)
}

fn parse_json_response(bytes: &[u8]) -> Result<Value, OpenCodeError> {
    serde_json::from_slice(bytes).map_err(|_| OpenCodeError::InvalidResponse)
}

fn response_exceeds_limit(content_length: u64, max_response_bytes: usize) -> bool {
    content_length > max_response_bytes as u64
}

fn read_body_line(
    body: &mut BodyStream,
    output: &mut Vec<u8>,
    limit: usize,
) -> Result<bool, OpenCodeError> {
    loop {
        let mut byte = [0_u8; 1];
        let count = body.read_body(&mut byte)?;
        if count == 0 {
            return Ok(!output.is_empty());
        }
        if output.len() >= limit {
            return Err(OpenCodeError::ResponseTooLarge);
        }
        if byte[0] == b'\n' {
            return Ok(true);
        }
        output.push(byte[0]);
    }
}

fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    output: &mut Vec<u8>,
    limit: usize,
    deadline: Instant,
) -> Result<bool, OpenCodeError> {
    output.clear();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OpenCodeError::Timeout);
        }
        reader
            .get_ref()
            .set_read_timeout(Some(remaining))
            .map_err(|_| OpenCodeError::Io)?;
        let available = reader.fill_buf().map_err(map_read_error)?;
        if available.is_empty() {
            return Ok(!output.is_empty());
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if output.len().saturating_add(take) > limit {
            return Err(OpenCodeError::ResponseTooLarge);
        }
        let has_newline = available.get(take.saturating_sub(1)) == Some(&b'\n');
        output.extend_from_slice(&available[..take]);
        reader.consume(take);
        if has_newline {
            return Ok(true);
        }
    }
}

fn map_read_error(error: std::io::Error) -> OpenCodeError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => OpenCodeError::Timeout,
        _ => OpenCodeError::Io,
    }
}

#[path = "../opencode_server_tests/mod.rs"]
#[cfg(test)]
mod tests;
