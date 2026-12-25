// Axum handlers preserve complete error Responses so status, headers, and bodies pass
// through the shared Operator boundary without reconstruction.
#![allow(clippy::result_large_err)]

use crate::agents::{
    AgentInstallation, PlanningDispatchBlocker, discover_local_installations,
    prepare_local_task_planning,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use crate::local_filesystem::open_selected_directory;
#[cfg(test)]
use axum::routing::patch;
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{DefaultBodyLimit, FromRef, Path, Query, State},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD},
};
use domain_task::{
    ConversationTaskOrigin, CreateStandaloneTask, PreparePlanningAssignment, ReviseTaskSpec,
    TaskService,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use domain_workspace::AddWorkspaceRoot;
use domain_workspace::{
    ArchiveWorkspace, BeginContextDocumentPurge, ChangeReplicationPolicy,
    ChangeWorkspaceRootStatus, CreateResourceRevisionUploadSession, CreateResourceUploadSession,
    CreateWorkspace, CreateWorkspaceInstructionRevision, EventContext, RenameWorkspace,
    ResourceService, ResourceUploadService,
    SetContextDocumentStatus as SetContextDocumentStatusCommand, SetWorkspaceDefaultAgentBinding,
    WorkspaceRootService, WorkspaceService,
};
use http_body::Body as HttpBody;
#[cfg(unix)]
use operator_ipc::unix::{
    AuthenticatedUnixConnection, PeerCredentials, TransportError as UnixTransportError,
    UnixEndpoint, UnixIpcListener,
};
#[cfg(windows)]
use operator_ipc::windows::{
    AuthenticatedWindowsConnection, TransportError as WindowsTransportError, WindowsEndpoint,
    WindowsIpcListener,
};
use operator_ipc::{
    DEFAULT_MAX_IN_FLIGHT_BODY_BYTES, InFlightBodyBudget, LogicalHeader, PROTOCOL_VERSION,
    ResponseHeader,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::ffi::OsString;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::path::PathBuf;
use std::{
    path::Path as FsPath,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use storage_core::{
    AgentBindingCreateRequest, AgentBindingDisableRequest, AgentBindingEnableRequest,
    AgentBindingRecord, AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord,
    AgentProfileViewRecord, ContextDocumentOwnerStatus, ContextDocumentStatusEventContext,
    FolderImportMetadata, IdempotentWorkspaceStore, LocalAgentEndpointBindingInput,
    LocalRuntimeWorkspaceBindingLookup, LocalRuntimeWorkspaceEnrollmentRequest, ReplicationPolicy,
    ResourceRecord, ResourceRevisionRecord, ResourceSearchRecord, ResourceStore, ResourceSummary,
    ResourceTextIndexRebuildRequest, ResourceTextMatchSpan, ResourceUploadChunkInput,
    ResourceUploadChunkReceiptRequest, ResourceUploadContentRange, ResourceUploadSessionRecord,
    ResourceUploadState, ResourceUploadStore, RuntimeIncarnationRecord, RuntimeLifecycleStore,
    RuntimeOfferRecord, RuntimeWorkspaceBindingRecord, RuntimeWorkspaceBindingStore, StateStore,
    StoreError, SuggestionTaskAcceptanceStore, TaskStore, TaskSummaryRecord, TaskView, Workspace,
    WorkspaceCreateRequest, WorkspaceInstructionRevisionRecord, WorkspaceRootRecord,
    WorkspaceRootStatusAction,
};
use storage_sqlite::{
    CoworkerEventContext, RuntimeOsPrincipalIdentity, SqliteCoworkerStore, SqliteWorkspaceStore,
};
use tokio::sync::oneshot as tokio_oneshot;
#[cfg(any(unix, windows))]
use tokio::{task::JoinSet, time::timeout};
use tower::ServiceExt;

#[path = "agent_auth_operator.rs"]
mod agent_auth_operator;
#[path = "agent_control_operator.rs"]
mod agent_control_operator;
#[path = "agent_credentials_routes.rs"]
mod agent_credentials_routes;
#[path = "agent_native_config_operator.rs"]
mod agent_native_config_operator;
#[path = "agent_quota_observation_operator.rs"]
mod agent_quota_observation_operator;
#[path = "agent_registry_operator.rs"]
mod agent_registry_operator;
#[path = "approval_operator.rs"]
mod approval_operator;
#[path = "artifact_capabilities.rs"]
mod artifact_capabilities;
#[path = "artifact_create_operator.rs"]
mod artifact_create_operator;
#[path = "artifact_format.rs"]
mod artifact_format;
#[path = "artifact_operator.rs"]
mod artifact_operator;
#[path = "automation_operator.rs"]
mod automation_operator;
#[path = "capability_invocations_operator.rs"]
mod capability_invocations_operator;
#[path = "connection_operator.rs"]
mod connection_operator;
#[path = "conversation_operator.rs"]
mod conversation_operator;
#[path = "coworker_operator.rs"]
mod coworker_operator;
#[path = "delegation_profiles_operator.rs"]
mod delegation_profiles_operator;
#[path = "dependency_invalidations_operator.rs"]
mod dependency_invalidations_operator;
#[path = "discover_operator.rs"]
mod discover_operator;
#[path = "goal_operator.rs"]
mod goal_operator;
#[path = "needs_you_operator.rs"]
mod needs_you_operator;
#[path = "notification_operator.rs"]
mod notification_operator;
#[cfg(all(test, unix))]
#[path = "operator_ipc_tests.rs"]
mod operator_ipc_tests;
#[cfg(all(test, unix))]
#[path = "operator_runtime_binding_tests.rs"]
mod operator_runtime_binding_tests;
#[path = "presentation_operator.rs"]
mod presentation_operator;
#[path = "rag_local_model_operator.rs"]
mod rag_local_model_operator;
#[path = "rag_retrieval_operator.rs"]
mod rag_retrieval_operator;
#[path = "resource_archive_operator.rs"]
mod resource_archive_operator;
#[cfg(all(test, unix))]
#[path = "resource_content_gc_operator_tests.rs"]
mod resource_content_gc_operator_tests;
#[path = "resource_dependencies_operator.rs"]
mod resource_dependencies_operator;
#[path = "routine_operator.rs"]
mod routine_operator;
#[cfg(all(test, unix))]
#[path = "routine_run_operator_tests.rs"]
mod routine_run_operator_tests;
#[path = "runtime_capability_hosts_operator.rs"]
mod runtime_capability_hosts_operator;
#[path = "runtime_offers_operator.rs"]
mod runtime_offers_operator;
#[path = "skill_operator.rs"]
mod skill_operator;
#[path = "suggestions_operator.rs"]
mod suggestions_operator;
#[path = "task_attempt_operator.rs"]
mod task_attempt_operator;
#[path = "task_control_operator.rs"]
mod task_control_operator;
#[path = "task_lead_handoff_operator.rs"]
mod task_lead_handoff_operator;
#[path = "trust_operator.rs"]
mod trust_operator;
#[path = "user_request_operator.rs"]
mod user_request_operator;
#[path = "verification_runs_operator.rs"]
mod verification_runs_operator;
#[path = "workspace_root_scan_operator.rs"]
mod workspace_root_scan_operator;
#[cfg(all(test, unix))]
#[path = "workspace_root_selection_operator_tests.rs"]
mod workspace_root_selection_operator_tests;
#[path = "zip_intake_operator.rs"]
mod zip_intake_operator;
#[path = "wave8_operator.rs"]
mod wave8_operator;

#[derive(Clone)]
struct ApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    lifecycle_blockers: Vec<RuntimeLifecycleBlocker>,
    runtime_identity: Arc<RuntimeOsPrincipalIdentity>,
    stream_admission: Arc<tokio::sync::Semaphore>,
    runtime_inventory_revision: Arc<AtomicU64>,
    stream_shutdown: tokio::sync::watch::Receiver<bool>,
    /// One native Conversation session supervisor per Operator process. Submit, Retry
    /// and Stop must all observe the same live Stop registry: a supervisor built per
    /// request would hold an empty registry, so a Stop would signal no attempt while
    /// the dispatched turn kept running under a different instance.
    supervisor: Arc<crate::agents::AgentSessionSupervisor>,
    /// Shared ConnectionService so device codes survive begin→poll. Constructed once
    /// per Operator; missing App client ID keeps begin fail-closed.
    connection_service: Arc<crate::connection_service::ConnectionService>,
    /// Runtime-local IsolationAttestation store for Attempt admission (Feature 005).
    /// Opened at Operator start; tests may leave this `None` so admit stays fail-closed.
    isolation_store: Option<Arc<crate::environment_isolation::RuntimeLocalIsolationStore>>,
    /// Runtime-private preparation journal for held-scope → attestation before admit.
    preparation_journal: Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
    /// In-process PENDING Core file-replace handoffs (same Runtime incarnation only).
    file_write_handoff_park:
        Option<Arc<crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark>>,
    /// One-slot shutdown signal shared with the lifecycle thread. `None` in
    /// fixtures and other embeddings where no lifecycle thread waits on it;
    /// the stop route then fails closed instead of reporting a stop.
    runtime_stop_sender: Option<std::sync::mpsc::SyncSender<()>>,
}

pub(crate) fn connection_service_for_store(
    store: &SqliteWorkspaceStore,
) -> Arc<crate::connection_service::ConnectionService> {
    let client_id = std::env::var("LITECOWORK_GITHUB_APP_CLIENT_ID")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    Arc::new(
        crate::connection_service::ConnectionService::new_with_store(
            client_id,
            storage_sqlite::SqliteConnectionStore::new(store.clone()),
        )
        .unwrap_or_else(|_| {
            crate::connection_service::ConnectionService::new(None)
                .expect("ConnectionService constructs without App client ID")
        }),
    )
}

/// Test-only supervisor handle for route fixtures. Production builds exactly one
/// supervisor in `OperatorServer::start`; fixtures use this so their router carries
/// the same single-registry shape the serving Operator has.
#[cfg(test)]
pub(crate) fn test_supervisor(
    store: &SqliteWorkspaceStore,
    runtime_id: impl AsRef<str>,
) -> Arc<crate::agents::AgentSessionSupervisor> {
    Arc::new(crate::agents::AgentSessionSupervisor::new(
        store.clone(),
        runtime_id.as_ref().to_owned(),
    ))
}

#[derive(Clone)]
struct RuntimeLifecycleApiState {
    store: SqliteWorkspaceStore,
    runtime_id: String,
    local_incarnation_id: String,
    lifecycle_blockers: Vec<RuntimeLifecycleBlocker>,
    stop_sender: Option<std::sync::mpsc::SyncSender<()>>,
    stop_receipts: Arc<
        std::sync::Mutex<
            std::collections::HashMap<
                String,
                crate::runtime_stop_operator::StoredStopReceipt,
            >,
        >,
    >,
}

#[derive(Clone)]
struct RuntimeWorkspaceBindingsApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
}

impl RuntimeLifecycleApiState {
    #[cfg(test)]
    fn new(
        store: SqliteWorkspaceStore,
        runtime_id: String,
        local_incarnation_id: String,
        lifecycle_blockers: Vec<RuntimeLifecycleBlocker>,
    ) -> Self {
        Self {
            store,
            runtime_id,
            local_incarnation_id,
            lifecycle_blockers,
            stop_sender: None,
            stop_receipts: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }

    #[cfg(test)]
    fn new_with_stop_sender(
        store: SqliteWorkspaceStore,
        runtime_id: String,
        local_incarnation_id: String,
        lifecycle_blockers: Vec<RuntimeLifecycleBlocker>,
        stop_sender: std::sync::mpsc::SyncSender<()>,
    ) -> Self {
        Self {
            store,
            runtime_id,
            local_incarnation_id,
            lifecycle_blockers,
            stop_sender: Some(stop_sender),
            stop_receipts: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }
}

impl axum::extract::FromRef<ApiState> for RuntimeLifecycleApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            lifecycle_blockers: state.lifecycle_blockers.clone(),
            stop_sender: state.runtime_stop_sender.clone(),
            stop_receipts: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }
}

impl axum::extract::FromRef<ApiState> for RuntimeWorkspaceBindingsApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
        }
    }
}

/// The Workspace-create route depends only on the durable store and authenticated
/// local identity. Keeping that projection explicit lets route tests exercise the
/// production handler without manufacturing an OS credential-store identity.
#[derive(Clone)]
struct WorkspaceCreateApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
}

impl axum::extract::FromRef<ApiState> for WorkspaceCreateApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
        }
    }
}

#[derive(Clone)]
struct WorkspaceInstructionApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
}

#[derive(Clone)]
struct WorkspacePolicyApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
}

/// Task creation needs only durable Workspace/Task state and the authenticated local
/// identity. Keep this projection small so the production route can be exercised without
/// constructing OS identity and stream-admission state in route tests.
#[derive(Clone)]
struct TaskCreateApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
}

#[derive(Clone)]
struct WorkspaceArchiveApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
}

impl axum::extract::FromRef<ApiState> for WorkspaceArchiveApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
        }
    }
}

impl axum::extract::FromRef<ApiState> for WorkspaceInstructionApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
        }
    }
}

impl axum::extract::FromRef<ApiState> for WorkspacePolicyApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
        }
    }
}

impl axum::extract::FromRef<ApiState> for TaskCreateApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RuntimeLifecycleBlocker {
    pub(crate) code: String,
    pub(crate) created_at: String,
}

#[derive(Serialize)]
struct RuntimeLifecycleBlockerView {
    blocker_id: String,
    code: &'static str,
    safe_message: &'static str,
    resolution_hint: &'static str,
    created_at: String,
}

#[derive(Serialize)]
struct RuntimeLifecycleView {
    runtime_id: String,
    startup_policy: String,
    incarnation: RuntimeIncarnationRecord,
    availability: String,
    blockers: Vec<RuntimeLifecycleBlockerView>,
}

pub struct OperatorServer {
    shutdown: Option<tokio_oneshot::Sender<()>>,
    admission_stopped: Option<mpsc::Receiver<()>>,
    thread: Option<JoinHandle<Result<(), String>>>,
    /// The local recurring trigger host. It owns the settlement of every
    /// Automation schedule trigger this Runtime hosts.
    trigger_host_worker: Option<automation_operator::AutomationTriggerHostWorker>,
}

enum OperatorIpcEndpoint {
    #[cfg(unix)]
    Unix {
        endpoint: UnixEndpoint,
        expected_peer_uid: u32,
    },
    #[cfg(windows)]
    Windows(WindowsEndpoint),
}

enum OperatorIpcListener {
    #[cfg(unix)]
    Unix {
        listener: UnixIpcListener,
        expected_peer_uid: u32,
    },
    #[cfg(windows)]
    Windows(WindowsIpcListener),
}

enum OperatorIpcConnection {
    #[cfg(unix)]
    Unix(AuthenticatedUnixConnection),
    #[cfg(windows)]
    Windows(AuthenticatedWindowsConnection),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamWriteOutcome {
    Sent,
    PeerDisconnected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OperatorAcceptError {
    Rejected,
    Capacity,
    Failed,
}

impl OperatorIpcEndpoint {
    fn derive(
        data_directory: &FsPath,
        runtime_identity: &RuntimeOsPrincipalIdentity,
    ) -> Result<Self, String> {
        operator_ipc::require_os_local_ipc().map_err(|_| {
            "authenticated local Operator IPC is unsupported on this platform".to_owned()
        })?;
        #[cfg(unix)]
        {
            let expected_peer_uid = runtime_identity
                .principal
                .unix_uid()
                .ok_or_else(|| "Unix IPC requires a bound effective UID".to_owned())?;
            let endpoint = UnixEndpoint::derive(data_directory)
                .map_err(|_| "local Operator IPC endpoint is unsafe".to_owned())?;
            Ok(Self::Unix {
                endpoint,
                expected_peer_uid,
            })
        }
        #[cfg(windows)]
        {
            if runtime_identity.principal.windows_logon_sid().is_none() {
                return Err("Windows IPC requires a bound logon-session identity".to_owned());
            }
            let endpoint = WindowsEndpoint::derive(data_directory)
                .map_err(|_| "local Operator IPC endpoint is unsafe".to_owned())?;
            Ok(Self::Windows(endpoint))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (data_directory, runtime_identity);
            Err("authenticated local Operator IPC is unsupported on this platform".to_owned())
        }
    }

    fn bind(self) -> Result<OperatorIpcListener, String> {
        match self {
            #[cfg(unix)]
            Self::Unix {
                endpoint,
                expected_peer_uid,
            } => endpoint
                .bind()
                .map(|listener| OperatorIpcListener::Unix {
                    listener,
                    expected_peer_uid,
                })
                .map_err(|_| "local Operator IPC endpoint is unsafe".to_owned()),
            #[cfg(windows)]
            Self::Windows(endpoint) => endpoint
                .bind()
                .map(OperatorIpcListener::Windows)
                .map_err(|_| "local Operator IPC endpoint is unsafe".to_owned()),
        }
    }
}

impl OperatorIpcListener {
    async fn accept(&self) -> Result<OperatorIpcConnection, OperatorAcceptError> {
        match self {
            #[cfg(unix)]
            Self::Unix {
                listener,
                expected_peer_uid,
            } => listener
                .accept(|peer: PeerCredentials| peer.uid == *expected_peer_uid)
                .await
                .map(OperatorIpcConnection::Unix)
                .map_err(|error| match error {
                    UnixTransportError::PeerRejected => OperatorAcceptError::Rejected,
                    UnixTransportError::CapacityExceeded => OperatorAcceptError::Capacity,
                    _ => OperatorAcceptError::Failed,
                }),
            #[cfg(windows)]
            Self::Windows(listener) => listener
                .accept()
                .await
                .map(OperatorIpcConnection::Windows)
                .map_err(|error| match error {
                    WindowsTransportError::PeerRejected => OperatorAcceptError::Rejected,
                    WindowsTransportError::CapacityExceeded => OperatorAcceptError::Capacity,
                    // Pipe create/connect races under load are retryable. Only
                    // irreversible listener loss should stop the Runtime.
                    WindowsTransportError::Io(_) | WindowsTransportError::DeadlineExceeded => {
                        OperatorAcceptError::Capacity
                    }
                    _ => OperatorAcceptError::Failed,
                }),
        }
    }
}

impl OperatorIpcConnection {
    async fn read_request(
        &mut self,
        budget: &Arc<InFlightBodyBudget>,
    ) -> Result<operator_ipc::RequestFrame, String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => connection
                .read_request(budget)
                .await
                .map_err(|_| "local Operator IPC request could not be read".to_owned()),
            #[cfg(windows)]
            Self::Windows(connection) => connection
                .read_request(budget)
                .await
                .map_err(|_| "local Operator IPC request could not be read".to_owned()),
        }
    }

    async fn write_response(&mut self, frame: &operator_ipc::ResponseFrame) -> Result<(), String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => connection
                .write_response(frame)
                .await
                .map_err(|_| "local Operator IPC response could not be sent".to_owned()),
            #[cfg(windows)]
            Self::Windows(connection) => connection
                .write_response(frame)
                .await
                .map_err(|_| "local Operator IPC response could not be sent".to_owned()),
        }
    }

    async fn write_stream_response(
        &mut self,
        frame: &operator_ipc::ResponseFrame,
    ) -> Result<StreamWriteOutcome, String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => match connection.write_stream_response(frame).await {
                Ok(()) => Ok(StreamWriteOutcome::Sent),
                Err(error) if is_expected_unix_stream_write_disconnect(&error) => {
                    Ok(StreamWriteOutcome::PeerDisconnected)
                }
                Err(_) => Err("local Operator stream handshake could not be sent".to_owned()),
            },
            #[cfg(windows)]
            Self::Windows(connection) => match connection.write_stream_response(frame).await {
                Ok(()) => Ok(StreamWriteOutcome::Sent),
                Err(error) if is_expected_windows_stream_write_disconnect(&error) => {
                    Ok(StreamWriteOutcome::PeerDisconnected)
                }
                Err(_) => Err("local Operator stream handshake could not be sent".to_owned()),
            },
        }
    }

    async fn write_stream_message(
        &mut self,
        message: &[u8],
        budget: &Arc<InFlightBodyBudget>,
    ) -> Result<StreamWriteOutcome, String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => {
                match connection.write_stream_message(message, budget).await {
                    Ok(()) => Ok(StreamWriteOutcome::Sent),
                    Err(error) if is_expected_unix_stream_write_disconnect(&error) => {
                        Ok(StreamWriteOutcome::PeerDisconnected)
                    }
                    Err(_) => Err("local Operator stream message could not be sent".to_owned()),
                }
            }
            #[cfg(windows)]
            Self::Windows(connection) => {
                match connection.write_stream_message(message, budget).await {
                    Ok(()) => Ok(StreamWriteOutcome::Sent),
                    Err(error) if is_expected_windows_stream_write_disconnect(&error) => {
                        Ok(StreamWriteOutcome::PeerDisconnected)
                    }
                    Err(_) => Err("local Operator stream message could not be sent".to_owned()),
                }
            }
        }
    }

    async fn wait_for_stream_disconnect(&mut self) -> Result<(), String> {
        match self {
            #[cfg(unix)]
            Self::Unix(connection) => match connection.wait_for_stream_disconnect().await {
                Ok(()) => Ok(()),
                Err(UnixTransportError::Io(error))
                    if is_expected_stream_peer_disconnect(error.kind()) =>
                {
                    Ok(())
                }
                Err(_) => Err("local Operator stream peer closed or sent invalid data".to_owned()),
            },
            #[cfg(windows)]
            Self::Windows(connection) => match connection.wait_for_stream_disconnect().await {
                Ok(()) => Ok(()),
                Err(WindowsTransportError::Io(error))
                    if is_expected_stream_peer_disconnect(error.kind()) =>
                {
                    Ok(())
                }
                Err(_) => Err("local Operator stream peer closed or sent invalid data".to_owned()),
            },
        }
    }
}

#[cfg(unix)]
fn is_expected_unix_stream_write_disconnect(error: &UnixTransportError) -> bool {
    match error {
        UnixTransportError::Io(error)
        | UnixTransportError::Protocol(operator_ipc::ProtocolError::Io(error)) => {
            is_expected_stream_peer_disconnect(error.kind())
        }
        _ => false,
    }
}

#[cfg(windows)]
fn is_expected_windows_stream_write_disconnect(error: &WindowsTransportError) -> bool {
    match error {
        WindowsTransportError::Io(error)
        | WindowsTransportError::Protocol(operator_ipc::ProtocolError::Io(error)) => {
            is_expected_stream_peer_disconnect(error.kind())
        }
        _ => false,
    }
}

#[cfg(any(unix, windows))]
fn is_expected_stream_peer_disconnect(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::NotConnected
    )
}

#[cfg(any(unix, windows))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OperatorRequestSettlement {
    Complete,
    MayStillBeRunning,
    Failed,
}

#[cfg(any(unix, windows))]
fn request_worker_failed(
    result: Result<OperatorRequestSettlement, tokio::task::JoinError>,
) -> bool {
    !matches!(result, Ok(OperatorRequestSettlement::Complete))
}

#[cfg(any(unix, windows))]
async fn drain_operator_workers(
    workers: &mut JoinSet<OperatorRequestSettlement>,
    mut worker_failed: bool,
    deadline: std::time::Duration,
    abort_settle_timeout: std::time::Duration,
) -> Result<(), String> {
    let drain = async {
        while let Some(result) = workers.join_next().await {
            worker_failed |= request_worker_failed(result);
        }
    };
    if timeout(deadline, drain).await.is_err() {
        workers.abort_all();
        let settle_aborted = async { while workers.join_next().await.is_some() {} };
        let _ = timeout(abort_settle_timeout, settle_aborted).await;
        return Err("local Operator request drain deadline expired".to_owned());
    }
    if worker_failed {
        Err("a local Operator request task failed".to_owned())
    } else {
        Ok(())
    }
}

#[cfg(any(unix, windows))]
async fn poll_ready_future<F: std::future::Future>(future: F) -> Option<F::Output> {
    use std::task::Poll;

    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| match future.as_mut().poll(context) {
        Poll::Ready(output) => Poll::Ready(Some(output)),
        Poll::Pending => Poll::Ready(None),
    })
    .await
}

#[cfg(any(unix, windows))]
fn finish_operator_runtime(
    runtime: tokio::runtime::Runtime,
    result: Result<(), String>,
    shutdown_timeout: std::time::Duration,
) -> Result<(), String> {
    runtime.shutdown_timeout(shutdown_timeout);
    result
}

fn finish_operator_thread(joined: thread::Result<Result<(), String>>) -> Result<(), String> {
    joined.unwrap_or_else(|_| Err("local Operator endpoint thread panicked".to_owned()))
}

#[cfg(any(unix, windows))]
fn finish_operator_thread_with_timeout(
    worker_thread: JoinHandle<Result<(), String>>,
    timeout: std::time::Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    while !worker_thread.is_finished() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            drop(worker_thread);
            return Err("local Operator endpoint thread shutdown deadline expired".to_owned());
        }
        thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
    }
    finish_operator_thread(worker_thread.join())
}

/// Marker added only after the local IPC adapter has authenticated the OS peer.
/// It is deliberately private so a transport caller cannot manufacture an
/// authenticated request by setting an HTTP header.
#[derive(Clone)]
struct AuthenticatedLocalPeer;

const MAX_OPERATOR_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const OPERATOR_STREAM_OUTPUT_RESERVATION_BYTES: usize = 8 * 1024 * 1024;
const OPERATOR_HANDLER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(any(unix, windows))]
const OPERATOR_ABORT_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(any(unix, windows))]
const OPERATOR_RUNTIME_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(any(unix, windows))]
const OPERATOR_THREAD_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(70);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceListResponse {
    items: Vec<Workspace>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
struct NativeWorkspaceRootSelectionRequest {
    workspace_id: String,
    expected_workspace_version: u64,
    selected_path_base64: String,
    watch_policy: String,
    replication_policy: String,
}

#[derive(Serialize)]
struct WorkspaceRootCreatedResponse {
    workspace_id: String,
    workspace_root_id: String,
    resource_id: String,
    display_name: String,
    watch_policy: String,
    replication_policy: String,
    status: String,
    location_availability: String,
    version: u64,
}

#[derive(Serialize)]
struct WorkspaceRootStatusResponse {
    #[serde(flatten)]
    root: WorkspaceRootRecord,
    location_availability: String,
}

#[derive(Serialize)]
struct AgentInstallationListResponse {
    items: Vec<AgentInstallation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeLocalAgentProfileBody {
    provider_key: String,
}

#[derive(Serialize)]
struct AgentProfilePageResponse {
    items: Vec<AgentProfileResponse>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct AgentProfileResponse {
    agent_profile_id: String,
    provider_key: String,
    display_name: String,
    endpoints: Vec<AgentEndpointResponse>,
    discovered_at: String,
    observations: Vec<AgentProfileObservationResponse>,
}

#[derive(Serialize)]
struct AgentEndpointResponse {
    endpoint_id: String,
    agent_profile_id: String,
    protocol: String,
    topology: String,
    protocol_version: Option<String>,
    capabilities: serde_json::Value,
}

#[derive(Serialize)]
struct AgentProfileObservationResponse {
    endpoint_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    compatible: bool,
    readiness: String,
    observed_at: String,
    offer_expires_at: String,
    constraints: serde_json::Value,
}

#[derive(Serialize)]
struct AgentBindingPageResponse {
    items: Vec<AgentBindingRecord>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct RuntimeWorkspaceBindingPageResponse {
    items: Vec<RuntimeWorkspaceBindingRecord>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAgentBindingBody {
    workspace_id: String,
    agent_profile_id: String,
    lead_eligible: bool,
    runtime_id: Option<String>,
    endpoint_selection_policy: Option<serde_json::Value>,
    auth_ref: Option<serde_json::Value>,
    configuration: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskListQuery {
    status: Option<String>,
    conversation_id: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationTaskListQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeWorkspaceBindingListQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeWorkspaceBindingListCursor {
    version: u8,
    workspace_id: String,
    limit: usize,
    after_binding_id: String,
}

#[derive(Serialize)]
struct TaskPageResponse {
    items: Vec<TaskSummaryRecord>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct TaskPlanningReadinessResponse {
    task_id: String,
    task_version: u64,
    task_spec_revision: u64,
    task_status: String,
    observed_at: String,
    dispatch_available: bool,
    planning_started: bool,
    agent_session_started: bool,
    plan_created: bool,
    blockers: Vec<PlanningDispatchBlocker>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReviseTaskSpecBody {
    parent_revisions: Vec<u64>,
    objective: String,
    #[serde(default)]
    constraints: Option<Vec<String>>,
    #[serde(default)]
    non_goals: Option<Vec<String>>,
    #[serde(default)]
    input_refs: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    required_outputs: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    acceptance_criteria: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    approvals_required: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    placement_preference: Option<serde_json::Value>,
    #[serde(default)]
    preferred_lead_agent_binding_id: Option<String>,
    #[serde(default)]
    lead_failover_policy: Option<serde_json::Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TaskListCursor {
    version: u8,
    workspace_id: String,
    status: Option<String>,
    conversation_id: Option<String>,
    created_at: String,
    task_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWorkspaceBody {
    name: String,
    replication_policy: Option<ReplicationPolicy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameWorkspaceBody {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateWorkspacePolicyBody {
    replication_policy: ReplicationPolicy,
    #[serde(default)]
    replication_scope_root_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetWorkspaceDefaultAgentBindingBody {
    #[serde(deserialize_with = "Option::<String>::deserialize")]
    agent_binding_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateResourceBody {
    display_name: String,
    media_type: String,
    content_base64: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetContextDocumentStatusBody {
    status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWorkspaceInstructionRevisionBody {
    parent_revisions: Vec<u64>,
    content_ref: serde_json::Value,
    content_digest: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceCreatedResponse {
    resource_id: String,
    workspace_id: String,
    resource_revision_id: String,
    display_name: String,
    media_type: String,
    content_digest: String,
    size_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceListResponse {
    items: Vec<ResourceSummary>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRootListResponse {
    items: Vec<storage_core::WorkspaceRootListRecord>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceListQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceRootListQuery {
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceSearchQuery {
    q: Option<String>,
    mode: Option<String>,
    kind: Option<String>,
    freshness: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

include!("operator_parts/part01.rs");
include!("operator_parts/part02.rs");
include!("operator_parts/part03.rs");
include!("operator_parts/part04.rs");
include!("operator_parts/part05.rs");
include!("operator_parts/part06.rs");
include!("operator_parts/part07.rs");
include!("operator_parts/part08.rs");
