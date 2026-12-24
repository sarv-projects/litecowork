impl LocalOperatorClient {
    fn new(app: &AppHandle) -> Result<Self, String> {
        operator_ipc::require_os_local_ipc().map_err(|_| {
            "Authenticated local Operator IPC is unsupported on this platform".to_owned()
        })?;
        #[cfg(unix)]
        {
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|_| "LiteCowork application data directory is unavailable".to_owned())?;
            Self::from_data_dir(&data_dir)
        }
        #[cfg(windows)]
        {
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|_| "LiteCowork application data directory is unavailable".to_owned())?;
            let endpoint = WindowsEndpoint::derive(&data_dir).map_err(|_| {
                "Local Operator IPC data directory is unavailable or unsafe".to_owned()
            })?;
            Ok(Self { endpoint })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = app;
            Err("Authenticated local Operator IPC is unsupported on this platform".to_owned())
        }
    }

    #[cfg(unix)]
    fn from_data_dir(data_dir: impl AsRef<std::path::Path>) -> Result<Self, String> {
        use std::os::unix::fs::MetadataExt;

        let endpoint = UnixEndpoint::derive(data_dir)
            .map_err(|_| "Local Operator IPC data directory is unavailable or unsafe".to_owned())?;
        let metadata = fs::symlink_metadata(endpoint.private_data_dir())
            .map_err(|_| "Local Operator IPC data directory is unavailable".to_owned())?;
        Ok(Self {
            endpoint,
            expected_peer_uid: metadata.uid(),
        })
    }

    fn get(&self, path: impl Into<String>) -> LocalOperatorRequest<'_> {
        LocalOperatorRequest::new(self, "GET", path.into())
    }

    fn post(&self, path: impl Into<String>) -> LocalOperatorRequest<'_> {
        LocalOperatorRequest::new(self, "POST", path.into())
    }

    fn put(&self, path: impl Into<String>) -> LocalOperatorRequest<'_> {
        LocalOperatorRequest::new(self, "PUT", path.into())
    }

    fn patch(&self, path: impl Into<String>) -> LocalOperatorRequest<'_> {
        LocalOperatorRequest::new(self, "PATCH", path.into())
    }

    #[cfg(any(unix, windows))]
    fn exchange_with_deadline(
        &self,
        method: String,
        path_and_query: String,
        headers: Vec<LogicalHeader>,
        body: Vec<u8>,
        deadline: Option<Instant>,
    ) -> Result<LocalOperatorResponse, String> {
        let request_id = format!(
            "tauri-{}-{}",
            std::process::id(),
            OPERATOR_REQUEST_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let body_length = u64::try_from(body.len())
            .map_err(|_| "Local Operator request exceeds its size limit".to_owned())?;
        let body_budget = operator_ipc_body_budget();
        let frame = RequestFrame::new(
            RequestHeader {
                protocol_version: PROTOCOL_VERSION,
                request_id: request_id.clone(),
                method,
                path_and_query,
                headers,
                body_length,
            },
            body,
            &body_budget,
        )
        .map_err(|_| "Local Operator request is invalid or exceeds its size limit".to_owned())?;

        let endpoint = self.endpoint.clone();
        #[cfg(unix)]
        let expected_peer_uid = self.expected_peer_uid;
        let budget = Arc::clone(&body_budget);
        let runtime = operator_ipc_runtime()?;
        let exchange = async move {
            // Unix checks SO_PEERCRED before frame IO; Windows admission uses
            // the named pipe's protected logon-SID DACL.
            #[cfg(unix)]
            let mut connection = endpoint
                .connect(|peer: PeerCredentials| peer.uid == expected_peer_uid)
                .await
                .map_err(|_| "Local Operator API is not responding".to_owned())?;
            #[cfg(windows)]
            let mut connection = endpoint
                .connect()
                .await
                .map_err(|_| "Local Operator API is not responding".to_owned())?;
            connection
                .write_request(&frame)
                .await
                .map_err(|_| "Local Operator request could not be sent".to_owned())?;
            connection
                .read_response(&budget)
                .await
                .map_err(|_| "Local Operator response could not be read".to_owned())
        };
        let response = match deadline {
            Some(deadline) => runtime.block_on(async move {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err("Local Operator readiness deadline elapsed".to_owned());
                }
                tokio::time::timeout(remaining, exchange)
                    .await
                    .map_err(|_| "Local Operator readiness deadline elapsed".to_owned())?
            })?,
            None => runtime.block_on(exchange)?,
        };
        let (header, body) = response.into_parts();
        Ok(LocalOperatorResponse {
            status: header.status,
            headers: header.headers,
            body,
            body_offset: 0,
        })
    }

    #[cfg(not(any(unix, windows)))]
    fn exchange(
        &self,
        _method: String,
        _path_and_query: String,
        _headers: Vec<LogicalHeader>,
        _body: Vec<u8>,
    ) -> Result<LocalOperatorResponse, String> {
        Err("Authenticated local Operator IPC is unsupported on this platform".to_owned())
    }

    #[cfg(not(any(unix, windows)))]
    fn exchange_with_deadline(
        &self,
        method: String,
        path_and_query: String,
        headers: Vec<LogicalHeader>,
        body: Vec<u8>,
        _deadline: Option<Instant>,
    ) -> Result<LocalOperatorResponse, String> {
        self.exchange(method, path_and_query, headers, body)
    }
}

#[cfg(any(unix, windows))]
fn operator_ipc_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    match OPERATOR_IPC_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| "Local Operator IPC client could not start".to_owned())
    }) {
        Ok(runtime) => Ok(runtime),
        Err(error) => Err(error.clone()),
    }
}

#[cfg(any(unix, windows))]
fn operator_ipc_body_budget() -> Arc<InFlightBodyBudget> {
    Arc::clone(OPERATOR_IPC_BODY_BUDGET.get_or_init(|| {
        InFlightBodyBudget::new(DEFAULT_MAX_IN_FLIGHT_BODY_BYTES)
            .expect("the fixed Operator IPC body budget is within protocol limits")
    }))
}

#[cfg(any(unix, windows))]
enum LocalOperatorStreamConnection {
    #[cfg(unix)]
    Unix(AuthenticatedUnixConnection),
    #[cfg(windows)]
    Windows(AuthenticatedWindowsConnection),
}

#[cfg(any(unix, windows))]
enum LocalPresentationStreamTarget {
    Conversation(String),
    Task(String),
    RuntimeInventory(String),
}

#[cfg(any(unix, windows))]
fn local_presentation_stream_subscription(
    workspace_id: &str,
    target: &LocalPresentationStreamTarget,
    resume_cursor: Option<&str>,
) -> serde_json::Value {
    let mut subscription = match target {
        LocalPresentationStreamTarget::Conversation(conversation_id) => serde_json::json!({
            "workspace_id": workspace_id,
            "conversation_ids": [conversation_id],
            "projection_types": ["conversation_presentation"]
        }),
        LocalPresentationStreamTarget::Task(task_id) => serde_json::json!({
            "workspace_id": workspace_id,
            "task_ids": [task_id],
            "projection_types": ["task_presentation"]
        }),
        LocalPresentationStreamTarget::RuntimeInventory(runtime_id) => serde_json::json!({
            "workspace_id": workspace_id,
            "runtime_ids": [runtime_id],
            "projection_types": ["runtime_inventory"]
        }),
    };
    if let Some(cursor) = resume_cursor {
        subscription
            .as_object_mut()
            .expect("stream subscription is a JSON object")
            .insert("resume_cursor".to_owned(), serde_json::json!(cursor));
    }
    subscription
}

#[cfg(any(unix, windows))]
impl LocalOperatorStreamConnection {
    async fn connect(client: LocalOperatorClient) -> Result<Self, String> {
        #[cfg(unix)]
        {
            let expected_peer_uid = client.expected_peer_uid;
            return client
                .endpoint
                .connect(|peer: PeerCredentials| peer.uid == expected_peer_uid)
                .await
                .map(Self::Unix)
                .map_err(|_| "Local Conversation stream is unavailable".to_owned());
        }
        #[cfg(windows)]
        {
            return client
                .endpoint
                .connect()
                .await
                .map(Self::Windows)
                .map_err(|_| "Local Conversation stream is unavailable".to_owned());
        }
    }

    async fn write_request(&mut self, frame: &RequestFrame) -> Result<(), String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => connection.write_request(frame).await,
            #[cfg(windows)]
            Self::Windows(connection) => connection.write_request(frame).await,
        }
        .map_err(|_| "Local Conversation stream request could not be sent".to_owned())
    }

    async fn read_stream_response(
        &mut self,
        budget: &Arc<InFlightBodyBudget>,
    ) -> Result<ResponseFrame, String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => connection.read_stream_response(budget).await,
            #[cfg(windows)]
            Self::Windows(connection) => connection.read_stream_response(budget).await,
        }
        .map_err(|_| "Local Conversation stream handshake could not be read".to_owned())
    }

    async fn read_stream_message_for_session(
        &mut self,
        budget: &Arc<InFlightBodyBudget>,
    ) -> Result<Option<StreamMessage>, String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => connection.read_stream_message_for_session(budget).await,
            #[cfg(windows)]
            Self::Windows(connection) => connection.read_stream_message_for_session(budget).await,
        }
        .map_err(|_| "Local Conversation stream ended unexpectedly".to_owned())
    }
}

/// Opens one authenticated duplex subscription. The cancellation receiver is raced
/// against each bounded frame read; dropping the connection releases daemon admission.
#[cfg(any(unix, windows))]
enum CancelledOperation<T> {
    Cancelled,
    Completed(T),
}

#[cfg(any(unix, windows))]
async fn run_until_cancelled<T, F>(
    cancel: &mut tokio::sync::oneshot::Receiver<()>,
    operation: F,
) -> CancelledOperation<T>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        biased;
        _ = cancel => CancelledOperation::Cancelled,
        output = operation => CancelledOperation::Completed(output),
    }
}

#[cfg(any(unix, windows))]
async fn read_local_presentation_stream<F, Fut>(
    app: AppHandle,
    workspace_id: String,
    target: LocalPresentationStreamTarget,
    resume_cursor: Option<String>,
    mut cancel: tokio::sync::oneshot::Receiver<()>,
    mut on_frame: F,
) -> Result<(), String>
where
    F: FnMut(serde_json::Value) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send,
{
    const MAX_SUBSCRIPTION_BYTES: usize = 16 * 1024;
    let client = match run_until_cancelled(&mut cancel, async move {
        tauri::async_runtime::spawn_blocking(move || {
            validated_operator_connection(&app, None, None).map(|(client, _)| client)
        })
        .await
        .map_err(|_| "Local presentation stream readiness check did not complete".to_owned())?
    })
    .await
    {
        CancelledOperation::Cancelled => return Ok(()),
        CancelledOperation::Completed(result) => result?,
    };

    let subscription =
        local_presentation_stream_subscription(&workspace_id, &target, resume_cursor.as_deref());
    let body = serde_json::to_vec(&subscription)
        .map_err(|_| "Presentation stream subscription is invalid".to_owned())?;
    if body.len() > MAX_SUBSCRIPTION_BYTES {
        return Err("Presentation stream subscription exceeds its size limit".to_owned());
    }
    let request_id = format!(
        "tauri-stream-{}-{}",
        std::process::id(),
        OPERATOR_REQUEST_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let body_budget = operator_ipc_body_budget();
    let request = RequestFrame::new(
        RequestHeader {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            method: "POST".to_owned(),
            path_and_query: "/v1/stream".to_owned(),
            headers: vec![
                LogicalHeader {
                    name: "X-Workspace-ID".to_owned(),
                    value: workspace_id,
                },
                LogicalHeader {
                    name: "Content-Type".to_owned(),
                    value: "application/json".to_owned(),
                },
            ],
            body_length: body.len() as u64,
        },
        body,
        &body_budget,
    )
    .map_err(|_| "Presentation stream subscription is invalid".to_owned())?;

    let mut connection = match run_until_cancelled(
        &mut cancel,
        LocalOperatorStreamConnection::connect(client),
    )
    .await
    {
        CancelledOperation::Cancelled => return Ok(()),
        CancelledOperation::Completed(result) => result?,
    };
    match run_until_cancelled(&mut cancel, connection.write_request(&request)).await {
        CancelledOperation::Cancelled => return Ok(()),
        CancelledOperation::Completed(result) => result?,
    }
    let handshake =
        match run_until_cancelled(&mut cancel, connection.read_stream_response(&body_budget)).await
        {
            CancelledOperation::Cancelled => return Ok(()),
            CancelledOperation::Completed(result) => result?,
        };
    if handshake.header.status != 200 || !handshake.body().is_empty() {
        return Err("Local Conversation stream subscription was rejected".to_owned());
    }

    loop {
        let next = match run_until_cancelled(
            &mut cancel,
            connection.read_stream_message_for_session(&body_budget),
        )
        .await
        {
            CancelledOperation::Cancelled => return Ok(()),
            CancelledOperation::Completed(result) => result?,
        };
        let Some(message) = next else {
            return Ok(());
        };
        let frame = serde_json::from_slice(message.body()).map_err(|_| {
            "Local Runtime returned an invalid presentation stream frame".to_owned()
        })?;
        match run_until_cancelled(&mut cancel, on_frame(frame)).await {
            CancelledOperation::Cancelled => return Ok(()),
            CancelledOperation::Completed(result) => result?,
        }
    }
}

struct LocalOperatorRequest<'a> {
    client: &'a LocalOperatorClient,
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<LogicalHeader>,
    body: Vec<u8>,
    serialization_error: Option<String>,
}

impl<'a> LocalOperatorRequest<'a> {
    fn new(client: &'a LocalOperatorClient, method: &str, path: String) -> Self {
        Self {
            client,
            method: method.to_owned(),
            path,
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
            serialization_error: None,
        }
    }

    fn header(mut self, name: impl AsRef<str>, value: impl ToString) -> Self {
        self.headers.push(LogicalHeader {
            name: name.as_ref().to_owned(),
            value: value.to_string(),
        });
        self
    }

    fn query<K, V>(mut self, pairs: &[(K, V)]) -> Self
    where
        K: AsRef<str>,
        V: ToString,
    {
        self.query.extend(
            pairs
                .iter()
                .map(|(key, value)| (key.as_ref().to_owned(), value.to_string())),
        );
        self
    }

    fn json<T: serde::Serialize + ?Sized>(mut self, value: &T) -> Self {
        match bounded_json_bytes(value, MAX_BODY_BYTES) {
            Ok(body) => self.body = body,
            Err(_) => {
                self.serialization_error = Some(
                    "Local Operator request could not be encoded or exceeds its size limit"
                        .to_owned(),
                )
            }
        }
        if !self
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case("content-type"))
        {
            self.headers.push(LogicalHeader {
                name: "Content-Type".to_owned(),
                value: "application/json".to_owned(),
            });
        }
        self
    }

    fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    fn send(self) -> Result<LocalOperatorResponse, String> {
        self.send_with_deadline_option(None)
    }

    fn send_with_deadline(self, deadline: Instant) -> Result<LocalOperatorResponse, String> {
        self.send_with_deadline_option(Some(deadline))
    }

    fn send_with_deadline_option(
        self,
        deadline: Option<Instant>,
    ) -> Result<LocalOperatorResponse, String> {
        if let Some(error) = self.serialization_error {
            return Err(error);
        }
        let path_and_query = append_query(&self.path, &self.query)?;
        self.client.exchange_with_deadline(
            self.method,
            path_and_query,
            self.headers,
            self.body,
            deadline,
        )
    }
}

struct BoundedJsonWriter {
    bytes: Vec<u8>,
    maximum_bytes: usize,
}

impl Write for BoundedJsonWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next_length = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "JSON body too large"))?;
        if next_length > self.maximum_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON body too large",
            ));
        }
        self.bytes.try_reserve(bytes.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::OutOfMemory, "JSON body allocation failed")
        })?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn bounded_json_bytes<T: serde::Serialize + ?Sized>(
    value: &T,
    maximum_bytes: usize,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut writer = BoundedJsonWriter {
        bytes: Vec::new(),
        maximum_bytes,
    };
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.bytes)
}

fn append_query(path: &str, query: &[(String, String)]) -> Result<String, String> {
    if query.is_empty() {
        return Ok(path.to_owned());
    }
    if path.contains('?') {
        return Err("Local Operator request path is invalid".to_owned());
    }
    let mut output = path.to_owned();
    for (index, (key, value)) in query.iter().enumerate() {
        output.push(if index == 0 { '?' } else { '&' });
        append_query_component(&mut output, key);
        output.push('=');
        append_query_component(&mut output, value);
    }
    Ok(output)
}

fn append_query_component(output: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(char::from(byte));
        } else if byte == b' ' {
            output.push('+');
        } else {
            output.push('%');
            output.push(char::from(HEX[(byte >> 4) as usize]));
            output.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
    }
}

struct LocalOperatorResponse {
    status: u16,
    headers: Vec<LogicalHeader>,
    body: BudgetedBody,
    body_offset: usize,
}

impl LocalOperatorResponse {
    fn status(&self) -> u16 {
        self.status
    }

    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
    }

    fn content_length(&self) -> Option<u64> {
        self.header("content-length")?.parse().ok()
    }
}

impl Read for LocalOperatorResponse {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let bytes = self.body.as_ref();
        let remaining = &bytes[self.body_offset..];
        let count = remaining.len().min(buffer.len());
        buffer[..count].copy_from_slice(&remaining[..count]);
        self.body_offset += count;
        Ok(count)
    }
}

fn read_bounded_response(response: LocalOperatorResponse) -> Result<Vec<u8>, String> {
    let status = response.status();
    let mut body = Vec::new();
    response
        .take(1024 * 1024 + 1)
        .read_to_end(&mut body)
        .map_err(|_| "Local Operator API response could not be read".to_owned())?;
    if body.len() > 1024 * 1024 {
        return Err("Local Operator API response exceeded its size limit".to_owned());
    }
    if !(200..300).contains(&status) {
        #[derive(serde::Deserialize)]
        struct ApiErrorBody {
            code: String,
            message: String,
            retryable: bool,
            correlation_id: String,
            details: Option<serde_json::Value>,
        }
        if let Ok(error) = serde_json::from_slice::<ApiErrorBody>(&body) {
            if !error.message.trim().is_empty() {
                let code_is_safe = !error.code.is_empty()
                    && error.code.len() <= 64
                    && error.code.bytes().all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'
                    });
                let correlation_is_safe = !error.correlation_id.is_empty()
                    && error.correlation_id.len() <= 128
                    && error
                        .correlation_id
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic());
                if code_is_safe && correlation_is_safe {
                    if error.code == "WORKSPACE_NOT_QUIESCENT" {
                        let blockers = workspace_archive_blocker_summaries(error.details.as_ref());
                        if !blockers.is_empty() {
                            return Err(format!(
                                "{}: {} [{}; retryable={}; reference={}]",
                                error.message.trim(),
                                blockers.join(", "),
                                error.code,
                                error.retryable,
                                error.correlation_id
                            ));
                        }
                    }
                    return Err(format!(
                        "{} [{}; retryable={}; reference={}]",
                        error.message.trim(),
                        error.code,
                        error.retryable,
                        error.correlation_id
                    ));
                }
                return Err(error.message.trim().to_owned());
            }
            let _ = error.details; // Details may contain internal context; keep them native-only.
        }
        return Err(format!("Local Operator API returned HTTP {status}"));
    }
    Ok(body)
}

fn workspace_archive_blocker_summaries(details: Option<&serde_json::Value>) -> Vec<String> {
    details
        .and_then(|details| details.get("blockers"))
        .and_then(serde_json::Value::as_array)
        .map(|blockers| {
            blockers
                .iter()
                .filter_map(|blocker| {
                    let kind = blocker.get("kind")?.as_str()?;
                    let count = blocker.get("count")?.as_u64()?;
                    let label = match kind {
                        "NONTERMINAL_TASKS" => "active Tasks",
                        "ENABLED_AUTOMATIONS" => "enabled Automations",
                        "ACTIVE_AUTOMATION_TRIGGERS" => "active Automation triggers",
                        "UNSETTLED_AUTOMATION_OCCURRENCES" => "unsettled Automation runs",
                        "UNSETTLED_CONVERSATION_TURNS" => "unsettled Conversation turns",
                        "UNSETTLED_AGENT_SESSIONS" => "active agent sessions",
                        "UNSETTLED_INVOCATIONS" => "unsettled capability invocations",
                        "ACTIVE_CAPABILITY_GRANTS" => "active capability grants",
                        "ACTIVE_CAPABILITY_ACTIVATIONS" => "active capability activations",
                        "ACTIVE_SECRET_LEASES" => "active SecretLeases",
                        "ACTIVE_EXECUTION_LEASES" => "active execution leases",
                        "ACTIVE_CONTROL_LEASES" => "active Environment control leases",
                        "LIVE_PERSISTENT_ENVIRONMENTS" => {
                            "persistent Environments requiring shutdown"
                        }
                        "ACTIVE_WORKSPACE_ROOTS" => "active Workspace roots",
                        "ACTIVE_CHANNEL_HOSTS" => "active channel hosts",
                        "UNRESOLVED_EFFECTS" => "unresolved Effects",
                        "PENDING_APPROVALS" => "pending approvals",
                        _ => return None,
                    };
                    Some(format!("{label}: {count}"))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tauri::command]
async fn start_local_runtime(app: AppHandle) -> Result<RuntimeStatus, String> {
    tauri::async_runtime::spawn_blocking(move || start_runtime(&app))
        .await
        .map_err(|_| "Runtime startup operation did not complete".to_owned())?
}

fn start_runtime(app: &AppHandle) -> Result<RuntimeStatus, String> {
    let deadline = Instant::now() + RUNTIME_STARTUP_DEADLINE;
    let state_dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "LiteCowork application data directory is unavailable".to_owned())?;
    let daemon = daemon_executable(app)?;
    #[cfg(target_os = "linux")]
    {
        let config_dir = app
            .path()
            .config_dir()
            .map_err(|_| "LiteCowork user configuration directory is unavailable".to_owned())?;
        systemd_user_service::start(&config_dir, &daemon, &state_dir, deadline)?;
    }
    let initial = runtime_status_until(app, deadline);
    if initial.process_running && initial.operator_ready {
        #[cfg(target_os = "linux")]
        systemd_user_service::verify_active(
            &app.path()
                .config_dir()
                .map_err(|_| "LiteCowork user configuration directory is unavailable".to_owned())?,
            &daemon,
            &state_dir,
            deadline,
        )?;
        return Ok(initial);
    }
    if Instant::now() >= deadline {
        return Err("LiteCowork Runtime startup status probe exceeded its deadline".to_owned());
    }

    let mut launched_child: Option<std::process::Child> = if !initial.process_running {
        #[cfg(target_os = "linux")]
        {
            None
        }
        #[cfg(not(target_os = "linux"))]
        {
            Some(
                Command::new(daemon)
                    .arg("run")
                    .arg("--data-dir")
                    .arg(&state_dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|_| "LiteCowork Runtime could not be started".to_owned())?,
            )
        }
    } else {
        None
    };

    loop {
        // Keep the process handle only through startup. This lets the Operator
        // distinguish a daemon that failed immediately from one that is still
        // recovering; dropping a live Child does not terminate the independent
        // Runtime after readiness succeeds.
        let child_exited = match launched_child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(_) => {
                    return Err(
                        "LiteCowork Runtime startup process could not be observed".to_owned()
                    );
                }
            },
            None => false,
        };
        if child_exited {
            launched_child.take();
            let status = runtime_status_until(app, deadline);
            if status.process_running && status.operator_ready {
                return Ok(status);
            }
            if !status.process_running {
                return Err(
                    "LiteCowork Runtime exited before its authenticated Operator API became ready"
                        .to_owned(),
                );
            }
            // Another process may have won the single-instance race after the
            // initial status probe. Continue observing that lock owner rather than
            // misreporting its in-progress startup as a failure.
        }
        let status = runtime_status_until(app, deadline);
        if status.process_running && status.operator_ready {
            #[cfg(target_os = "linux")]
            systemd_user_service::verify_active(
                &app.path().config_dir().map_err(|_| {
                    "LiteCowork user configuration directory is unavailable".to_owned()
                })?,
                &daemon,
                &state_dir,
                deadline,
            )?;
            // The Runtime has its own single-instance lock and lifecycle. The
            // desktop intentionally does not retain process ownership after the
            // authenticated readiness handshake.
            drop(launched_child.take());
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err("LiteCowork Runtime process is present, but its authenticated Operator API did not become ready in time".to_owned());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn runtime_status_until(app: &AppHandle, deadline: Instant) -> RuntimeStatus {
    if Instant::now() >= deadline {
        return unavailable_runtime_status("Runtime status probe deadline elapsed", true);
    }
    let state_dir = match app.path().app_data_dir() {
        Ok(path) => path,
        Err(_) => {
            return RuntimeStatus {
                state: "UNAVAILABLE".to_owned(),
                runtime_id: None,
                local_incarnation_id: None,
                blockers: Vec::new(),
                last_shutdown_clean: None,
                process_running: false,
                operator_ready: false,
                daemon_available: false,
                detail: Some("Application data directory is unavailable".to_owned()),
            };
        }
    };
    let daemon = match daemon_executable(app) {
        Ok(path) => path,
        Err(error) => {
            return RuntimeStatus {
                state: "UNAVAILABLE".to_owned(),
                runtime_id: None,
                local_incarnation_id: None,
                blockers: Vec::new(),
                last_shutdown_clean: None,
                process_running: false,
                operator_ready: false,
                daemon_available: false,
                detail: Some(error),
            };
        }
    };

    let command_deadline = (Instant::now() + STATUS_COMMAND_PROBE_TIMEOUT).min(deadline);
    let status_bytes = match run_bounded_status_command(daemon, state_dir, command_deadline) {
        Ok(bytes) => bytes,
        Err(_) => return unavailable_runtime_status("Runtime status could not be read", true),
    };
    match serde_json::from_slice::<RuntimeStatusWire>(&status_bytes) {
        Ok(status) => {
            let process_running = status.process_running.unwrap_or(false);
            let operator_ready = process_running
                && probe_operator_readiness_until(
                    app,
                    status.runtime_id.as_deref(),
                    status.local_incarnation_id.as_deref(),
                    deadline,
                );
            RuntimeStatus {
                state: status.state,
                runtime_id: status.runtime_id,
                local_incarnation_id: status.local_incarnation_id,
                blockers: status.blockers.unwrap_or_default(),
                last_shutdown_clean: status.last_shutdown_clean,
                process_running,
                operator_ready,
                daemon_available: true,
                detail: (process_running && !operator_ready).then(|| {
                    "Runtime process is present, but authenticated Operator IPC is unavailable"
                        .to_owned()
                }),
            }
        }
        Err(_) => {
            unavailable_runtime_status("Runtime returned an unsupported status document", true)
        }
    }
}

fn unavailable_runtime_status(detail: &str, daemon_available: bool) -> RuntimeStatus {
    RuntimeStatus {
        state: "UNAVAILABLE".to_owned(),
        runtime_id: None,
        local_incarnation_id: None,
        blockers: Vec::new(),
        last_shutdown_clean: None,
        process_running: false,
        operator_ready: false,
        daemon_available,
        detail: Some(detail.to_owned()),
    }
}

fn run_bounded_status_command(
    daemon: PathBuf,
    state_dir: PathBuf,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    if Instant::now() >= deadline {
        return Err("Runtime status deadline elapsed".to_owned());
    }
    let mut child = Command::new(daemon)
        .arg("status")
        .arg("--data-dir")
        .arg(state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Runtime status process could not start".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Runtime status output is unavailable".to_owned())?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    if thread::Builder::new()
        .name("litecowork-runtime-status-output".to_owned())
        .spawn(move || {
            let mut output = Vec::new();
            let mut reader = stdout.take((MAX_RUNTIME_STATUS_BYTES + 1) as u64);
            let result = reader
                .read_to_end(&mut output)
                .map(|_| output)
                .map_err(|_| "Runtime status output could not be read".to_owned());
            let _ = sender.send(result);
        })
        .is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Runtime status output reader could not start".to_owned());
    }

    let exit_status = loop {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Runtime status command exceeded its deadline".to_owned());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(Duration::from_millis(10).min(remaining));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Runtime status process could not be observed".to_owned());
            }
        }
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let output = receiver
        .recv_timeout(remaining)
        .map_err(|_| "Runtime status output exceeded its deadline".to_owned())??;
    if !exit_status.success() || output.len() > MAX_RUNTIME_STATUS_BYTES {
        return Err("Runtime status response is invalid or oversized".to_owned());
    }
    Ok(output)
}

fn probe_operator_readiness_until(
    app: &AppHandle,
    expected_runtime_id: Option<&str>,
    expected_incarnation_id: Option<&str>,
    deadline: Instant,
) -> bool {
    let (Some(expected_runtime_id), Some(expected_incarnation_id)) =
        (expected_runtime_id, expected_incarnation_id)
    else {
        return false;
    };
    validated_operator_connection_until(
        app,
        Some(expected_runtime_id),
        Some(expected_incarnation_id),
        deadline,
    )
    .is_ok()
}

#[derive(serde::Deserialize)]
struct RuntimeStatusWire {
    state: String,
    runtime_id: Option<String>,
    local_incarnation_id: Option<String>,
    blockers: Option<Vec<String>>,
    last_shutdown_clean: Option<bool>,
    #[serde(default)]
    process_running: Option<bool>,
}

fn daemon_executable(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("LITECOWORKD_PATH") {
        let candidate = PathBuf::from(path);
        if candidate.is_file() {
            return Ok(candidate);
        }
        return Err("Configured LiteCowork Runtime executable is unavailable".to_owned());
    }

    let filename = if cfg!(windows) {
        "litecoworkd.exe"
    } else {
        "litecoworkd"
    };
    let mut candidates = Vec::new();
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("binaries").join(filename));
        candidates.push(resource_dir.join(filename));
    }
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(parent) = current_exe.parent() {
            candidates.push(parent.join(filename));
        }
    }
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|directory| directory.join(filename)));
    }
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| "LiteCowork Runtime executable was not found".to_owned())
}

fn prepare_desktop_shell_runtime_isolation() -> Option<std::fs::File> {
    use fs2::FileExt;

    let base_dir = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_STATE_HOME"))
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| std::path::PathBuf::from(home).join(".local").join("state"))
        })
        .map(|root| root.join("app.litecowork.desktop"))?;

    if std::fs::create_dir_all(&base_dir).is_err() {
        return None;
    }

    // Isolate WebView2 user-data directory on Windows when not explicitly overridden
    // so stale or locked default EBWebView profiles do not trigger 0x8000FFFF crashes.
    #[cfg(windows)]
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
        let profile_dir = base_dir.join("webview2-profile");
        if std::fs::create_dir_all(&profile_dir).is_ok() {
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &profile_dir);
        }
    }

    // Enforce single-instance desktop shell ownership so a second launch does not
    // contend on the WebView2 user-data folder.
    let lock_path = base_dir.join("desktop-shell.lock");
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .ok()?;
    if lock_file.try_lock_exclusive().is_err() {
        eprintln!(
            "Another LiteCowork desktop instance is already running; exiting cleanly to protect WebView2 profile state."
        );
        std::process::exit(0);
    }
    Some(lock_file)
}

const TRAY_ID: &str = "litecowork-tray";
const TRAY_TOOLTIP: &str = "LiteCowork";
const TRAY_MAIN_WINDOW_LABEL: &str = "main";
const TRAY_MENU_SHOW_ID: &str = "tray_show_focus";
const TRAY_MENU_NEW_CHAT_ID: &str = "tray_new_chat";
const TRAY_MENU_QUIT_ID: &str = "tray_quit";
const TRAY_NEW_CHAT_EVENT: &str = "litecowork://tray-new-chat";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayMenuAction {
    ShowMain,
    NewChat,
    Quit,
}

fn resolve_tray_menu_action(menu_id: &str) -> Option<TrayMenuAction> {
    match menu_id {
        TRAY_MENU_SHOW_ID => Some(TrayMenuAction::ShowMain),
        TRAY_MENU_NEW_CHAT_ID => Some(TrayMenuAction::NewChat),
        TRAY_MENU_QUIT_ID => Some(TrayMenuAction::Quit),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayLeftClickAction {
    RestoreAndFocus,
    Hide,
}

fn resolve_tray_left_click_action(
    is_visible: bool,
    is_minimized: bool,
    is_focused: bool,
) -> TrayLeftClickAction {
    if is_visible && !is_minimized && is_focused {
        TrayLeftClickAction::Hide
    } else {
        TrayLeftClickAction::RestoreAndFocus
    }
}

fn restore_and_focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(TRAY_MAIN_WINDOW_LABEL) {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn toggle_or_restore_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(TRAY_MAIN_WINDOW_LABEL) {
        let is_visible = window.is_visible().unwrap_or(false);
        let is_minimized = window.is_minimized().unwrap_or(false);
        let is_focused = window.is_focused().unwrap_or(false);
        match resolve_tray_left_click_action(is_visible, is_minimized, is_focused) {
            TrayLeftClickAction::Hide => {
                let _ = window.hide();
            }
            TrayLeftClickAction::RestoreAndFocus => {
                if is_minimized {
                    let _ = window.unminimize();
                }
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
    }
}

