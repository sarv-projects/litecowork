//! Windows spawned-daemon journey for POST /v1/runtime-lifecycle/stop:
//! READY -> refused CANCEL (quiescence UNKNOWN) -> accepted STOP_ANYWAY ->
//! clean process exit -> restart READY (new incarnation) -> stop again.

use super::{RuntimeState, STATE_FILE, read_state};
use operator_ipc::{
    DEFAULT_MAX_IN_FLIGHT_BODY_BYTES, InFlightBodyBudget, LogicalHeader, PROTOCOL_VERSION,
    RequestFrame, RequestHeader, windows::WindowsEndpoint,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CHILD_DATA_DIRECTORY: &str = "LITECOWORK_TEST_RUNTIME_DATA_DIRECTORY";
const CHILD_ENTRY_TEST: &str =
    "runtime::runtime_stop_windows_tests::spawned_runtime_stop_process_probe";
const CHILD_START_DEADLINE: Duration = Duration::from_secs(60);
const CHILD_STOP_DEADLINE: Duration = Duration::from_secs(60);

struct RuntimeChild(Child);

impl RuntimeChild {
    fn spawn(data_directory: &Path) -> Self {
        let mut command = Command::new(std::env::current_exe().expect("current test executable"));
        command
            .args(["--exact", CHILD_ENTRY_TEST, "--nocapture"])
            .env(CHILD_DATA_DIRECTORY, data_directory)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Self(command.spawn().expect("spawn Runtime process test child"))
    }

    fn wait_exit(&mut self) -> (std::process::ExitStatus, String, String) {
        let deadline = Instant::now() + CHILD_STOP_DEADLINE;
        loop {
            if let Some(status) = self.0.try_wait().expect("check Runtime child") {
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut out) = self.0.stdout.take() {
                    use std::io::Read;
                    let _ = out.read_to_string(&mut stdout);
                }
                if let Some(mut err) = self.0.stderr.take() {
                    use std::io::Read;
                    let _ = err.read_to_string(&mut stderr);
                }
                return (status, stdout, stderr);
            }
            assert!(
                Instant::now() < deadline,
                "Runtime child did not exit within the stop deadline"
            );
            thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for RuntimeChild {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn spawned_runtime_stop_process_probe() {
    let Some(directory) = std::env::var_os(CHILD_DATA_DIRECTORY) else {
        return;
    };
    super::run_with_test_identity_providers(Path::new(&directory))
        .expect("spawned Runtime exits after Operator stop");
}

fn operator_request(
    data_directory: &Path,
    request_id: &str,
    method: &str,
    path: &str,
    headers: Vec<LogicalHeader>,
    body: Vec<u8>,
) -> Result<(u16, Value), String> {
    let endpoint =
        WindowsEndpoint::derive(data_directory).map_err(|error| format!("{error:?}"))?;
    let budget =
        InFlightBodyBudget::new(DEFAULT_MAX_IN_FLIGHT_BODY_BYTES).map_err(|e| format!("{e:?}"))?;
    let request = RequestFrame::new(
        RequestHeader {
            protocol_version: PROTOCOL_VERSION,
            request_id: request_id.to_owned(),
            method: method.to_owned(),
            path_and_query: path.to_owned(),
            headers,
            body_length: body.len() as u64,
        },
        body,
        &budget,
    )
    .map_err(|error| format!("{error:?}"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let mut connection = tokio::time::timeout(Duration::from_secs(3), endpoint.connect())
            .await
            .map_err(|_| "Operator connection deadline expired".to_owned())?
            .map_err(|error| format!("{error:?}"))?;
        connection
            .write_request(&request)
            .await
            .map_err(|error| format!("{error:?}"))?;
        let response = tokio::time::timeout(Duration::from_secs(10), connection.read_response(&budget))
            .await
            .map_err(|_| "Operator response deadline expired".to_owned())?
            .map_err(|error| format!("{error:?}"))?;
        if response.header.request_id != request_id {
            return Err("Operator response request ID did not correlate".to_owned());
        }
        let value: Value = serde_json::from_slice(response.body()).unwrap_or(Value::Null);
        Ok((response.header.status, value))
    })
}

fn lifecycle_ready(child: &mut RuntimeChild, data_directory: &Path) -> Value {
    let deadline = Instant::now() + CHILD_START_DEADLINE;
    loop {
        if let Some(status) = child.0.try_wait().expect("check Runtime startup") {
            panic!("Runtime exited before lifecycle readiness ({status})");
        }
        match operator_request(
            data_directory,
            "runtime-lifecycle-startup-probe",
            "GET",
            "/v1/runtime-lifecycle",
            Vec::new(),
            Vec::new(),
        ) {
            Ok((200, value)) if value["incarnation"]["recovery_state"] == "READY" => return value,
            Ok((status, value)) => {
                assert!(
                    Instant::now() < deadline,
                    "Runtime lifecycle never READY (status {status}): {value}"
                );
            }
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "Runtime lifecycle endpoint did not become ready: {error}"
                );
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn post_stop(
    data_directory: &Path,
    request_id: &str,
    idempotency_key: &str,
    version: u64,
    incarnation_id: &str,
    drain_choice: &str,
) -> (u16, Value) {
    let body = json!({
        "drain_choice": drain_choice,
        "expected_incarnation_id": incarnation_id,
    })
    .to_string()
    .into_bytes();
    operator_request(
        data_directory,
        request_id,
        "POST",
        "/v1/runtime-lifecycle/stop",
        vec![
            LogicalHeader {
                name: "content-type".to_owned(),
                value: "application/json".to_owned(),
            },
            LogicalHeader {
                name: "idempotency-key".to_owned(),
                value: idempotency_key.to_owned(),
            },
            LogicalHeader {
                name: "if-match".to_owned(),
                value: version.to_string(),
            },
        ],
        body,
    )
    .expect("stop request completes")
}

#[test]
fn spawned_runtime_stops_via_operator_route_and_restarts_ready() {
    let directory = tempfile::tempdir().expect("private Runtime directory");

    let mut first_child = RuntimeChild::spawn(directory.path());
    let first = lifecycle_ready(&mut first_child, directory.path());
    let runtime_id = first["runtime_id"].as_str().expect("runtime id").to_owned();
    let first_incarnation = first["incarnation"]["runtime_incarnation_id"]
        .as_str()
        .expect("incarnation id")
        .to_owned();
    let first_version = first["incarnation"]["version"]
        .as_u64()
        .expect("incarnation version");

    // UNKNOWN preview: CANCEL is refused and the daemon keeps running.
    let (status, body) = post_stop(
        directory.path(),
        "stop-cancel-1",
        "stop-cancel-key-1",
        first_version,
        &first_incarnation,
        "CANCEL",
    );
    assert_eq!(status, 202, "cancel receipt: {body}");
    assert_eq!(body["accepted"], false);
    assert_eq!(body["blockers"][0]["code"], "RUNTIME_QUIESCENCE_UNKNOWN");
    assert!(
        first_child.0.try_wait().expect("check after refused stop").is_none(),
        "refused stop must leave the Runtime running"
    );

    // STOP_ANYWAY is accepted, signals the drain, and the process exits clean.
    let (status, body) = post_stop(
        directory.path(),
        "stop-anyway-1",
        "stop-anyway-key-1",
        first_version,
        &first_incarnation,
        "STOP_ANYWAY",
    );
    assert_eq!(status, 202, "stop receipt: {body}");
    assert_eq!(body["accepted"], true);
    assert_eq!(body["runtime_id"], runtime_id);
    let (exit_status, stdout, stderr) = first_child.wait_exit();
    assert!(
        exit_status.success(),
        "Runtime stop exit failed: stdout={stdout} stderr={stderr}"
    );
    let stopped_state = read_state(&directory.path().join(STATE_FILE))
        .expect("read stopped Runtime state")
        .expect("Runtime state persists");
    assert_eq!(stopped_state.recovery_state, RuntimeState::Stopped);
    assert!(stopped_state.last_shutdown_clean);

    // Restart: READY under a new incarnation, then stop cleanly again.
    let mut second_child = RuntimeChild::spawn(directory.path());
    let second = lifecycle_ready(&mut second_child, directory.path());
    let second_incarnation = second["incarnation"]["runtime_incarnation_id"]
        .as_str()
        .expect("second incarnation id")
        .to_owned();
    assert_ne!(second_incarnation, first_incarnation);
    let second_version = second["incarnation"]["version"]
        .as_u64()
        .expect("second incarnation version");
    let (status, body) = post_stop(
        directory.path(),
        "stop-anyway-2",
        "stop-anyway-key-2",
        second_version,
        &second_incarnation,
        "STOP_ANYWAY",
    );
    assert_eq!(status, 202, "second stop receipt: {body}");
    assert_eq!(body["accepted"], true);
    let (exit_status, stdout, stderr) = second_child.wait_exit();
    assert!(
        exit_status.success(),
        "second Runtime stop exit failed: stdout={stdout} stderr={stderr}"
    );
}