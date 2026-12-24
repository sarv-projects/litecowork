use super::*;
use axum::body::Body;
use axum::extract::FromRef;
use axum::http::{HeaderValue, Request};
use domain_workspace::{CreateWorkspace, WorkspaceService};
use storage_core::BlobPurpose;
use storage_sqlite::{FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider};
use tower::ServiceExt;
use zeroize::Zeroizing;

#[derive(Clone)]
struct TestApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    runtime_identity: Arc<storage_sqlite::RuntimeOsPrincipalIdentity>,
    isolation_store: Option<Arc<crate::environment_isolation::RuntimeLocalIsolationStore>>,
    preparation_journal:
        Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
}

impl FromRef<TestApiState> for TaskAttemptApiState {
    fn from_ref(state: &TestApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            runtime_identity: state.runtime_identity.clone(),
            isolation_store: state.isolation_store.clone(),
            preparation_journal: state.preparation_journal.clone(),
        }
    }
}

struct TestKeys;

impl WorkspaceBlobKeyProvider for TestKeys {
    fn current_key(
        &self,
        _workspace_id: &str,
        _purpose: BlobPurpose,
    ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
        Ok(WorkspaceBlobKey {
            version: 1,
            bytes: Zeroizing::new([9_u8; 32]),
        })
    }

    fn key_by_version(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        version: u32,
    ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
        if version != 1 {
            return Err(storage_core::StoreError::Blob(
                "unknown Attempt route test key version".to_owned(),
            ));
        }
        self.current_key(workspace_id, purpose)
    }
}

fn test_router() -> (Router, tempfile::TempDir, String) {
    let directory = tempfile::tempdir().expect("attempt route fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict attempt fixture directory");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("SQLite store opens");
    let workspace_id = "workspace-attempt-route".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Attempt route".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-attempt-route".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "correlation-attempt-route".to_owned(),
                causation_id: None,
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
        })
        .expect("workspace");
    let router = routes_with_state::<TestApiState>().with_state(TestApiState {
        store,
        principal_id: "principal-1".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        local_incarnation_id: "incarnation-local".to_owned(),
        runtime_identity: Arc::new(
            storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                .expect("test OS identity"),
        ),
        isolation_store: None,
        preparation_journal: None,
    });
    (router, directory, workspace_id)
}

include!("part1.rs");
include!("part2.rs");
include!("part3.rs");
