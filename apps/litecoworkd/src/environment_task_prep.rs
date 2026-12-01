//! Task-owned Environment create → READY for lead Attempt admission prep (005-T04/T08).
//!
//! Persists a TASK_SHARED LocalWorkspace Environment through the durable Environment
//! store as PROVISIONING then READY with a provider binding. Live Bubblewrap hold and
//! IsolationAttestation remain separate; this only closes the durable READY row gap
//! that Operator admit already requires before binding an attestation.

#![allow(dead_code)]

use domain_environment::{
    EnvironmentLifecycle, LifecycleDecision, ProviderProvisionResult, ProviderReadinessProof,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use storage_core::{
    BudgetCeiling, BudgetEnforcement, BudgetEnforcementPolicy, EnvironmentBackupPolicy,
    EnvironmentClass, EnvironmentConfig, EnvironmentCreateRequest, EnvironmentHealth,
    EnvironmentIdentity, EnvironmentLifecycleRequest, EnvironmentLifetime, EnvironmentOwner,
    EnvironmentRecord, EnvironmentRequestIdentity, EnvironmentSharingScope, EnvironmentStatus,
    EnvironmentStore, EventDraft, FilesystemIsolation, IsolationSpec, NetworkMode, NetworkPolicy,
    PrincipalId, ProcessIsolation, ProviderBindingCommit, ResourceLimits, ResourceScope,
    RuntimeId, RuntimeIncarnationId, StoreError, TaskId, WorkspaceId,
};
use storage_sqlite::SqliteEnvironmentStore;

const PROVIDER_KIND: &str = "local-bubblewrap";

#[derive(Clone, Debug)]
pub(crate) struct TaskEnvironmentPrepRequest {
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub principal_id: String,
    pub environment_id: String,
    pub request_id: String,
    pub recorded_at: String,
    /// Must be a canonical UTC timestamp not after SQLite CURRENT_TIMESTAMP.
    pub provider_observed_at: String,
    pub provider_locator_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskEnvironmentPrepResult {
    pub environment: EnvironmentRecord,
    pub created: bool,
}

#[derive(Debug)]
pub(crate) enum TaskEnvironmentPrepError {
    Invalid(String),
    Store(StoreError),
    Lifecycle(String),
}

impl From<StoreError> for TaskEnvironmentPrepError {
    fn from(value: StoreError) -> Self {
        Self::Store(value)
    }
}

/// Create a Task-owned TASK_SHARED Environment in PROVISIONING and transition it to READY.
///
/// Exact request replay returns the existing READY row. This does not start Bubblewrap,
/// write IsolationAttestation, or admit an Attempt.
pub(crate) fn provision_task_shared_environment_ready(
    store: &SqliteEnvironmentStore,
    request: TaskEnvironmentPrepRequest,
) -> Result<TaskEnvironmentPrepResult, TaskEnvironmentPrepError> {
    let workspace_id = WorkspaceId::new(request.workspace_id.as_str())
        .map_err(|error| TaskEnvironmentPrepError::Invalid(error.to_string()))?;
    let task_id = TaskId::new(request.task_id.as_str())
        .map_err(|error| TaskEnvironmentPrepError::Invalid(error.to_string()))?;
    let runtime_id = RuntimeId::new(request.runtime_id.as_str())
        .map_err(|error| TaskEnvironmentPrepError::Invalid(error.to_string()))?;
    let incarnation_id = RuntimeIncarnationId::new(request.runtime_incarnation_id.as_str())
        .map_err(|error| TaskEnvironmentPrepError::Invalid(error.to_string()))?;
    let environment_id = storage_core::EnvironmentId::new(request.environment_id.as_str())
        .map_err(|error| TaskEnvironmentPrepError::Invalid(error.to_string()))?;
    let principal_id = PrincipalId::new(request.principal_id.as_str())
        .map_err(|error| TaskEnvironmentPrepError::Invalid(error.to_string()))?;

    if let Some(existing) = store.get_environment(workspace_id.as_str(), environment_id.as_str())? {
        if existing.status() == EnvironmentStatus::Ready
            && existing.identity().owner.task_id.as_ref() == Some(&task_id)
            && existing.identity().runtime_id == runtime_id
        {
            return Ok(TaskEnvironmentPrepResult {
                environment: existing,
                created: false,
            });
        }
        return Err(TaskEnvironmentPrepError::Invalid(
            "Environment already exists in a non-reusable state for Task admission prep".to_owned(),
        ));
    }

    let identity = EnvironmentIdentity {
        environment_id: environment_id.clone(),
        runtime_id: runtime_id.clone(),
        owner_workspace_id: workspace_id.clone(),
        owner: EnvironmentOwner {
            task_id: Some(task_id.clone()),
            attempt_id: None,
            coworker_id: None,
            principal_id: None,
        },
        created_by_incarnation_id: Some(incarnation_id.clone()),
    };
    let config = EnvironmentConfig {
        name: format!("task-{}-environment", task_id.as_str()),
        provider_kind: PROVIDER_KIND.to_owned(),
        class: EnvironmentClass::LocalWorkspace,
        lifetime: EnvironmentLifetime::TaskRetained,
        sharing_scope: EnvironmentSharingScope::TaskShared,
        source_resources: Vec::new(),
        resource_limits: ResourceLimits {
            cpu_millis: 1000,
            memory_bytes: 256 * 1024 * 1024,
            storage_bytes: 64 * 1024 * 1024,
            max_processes: Some(32),
            max_lifetime_seconds: Some(300),
        },
        network_policy: NetworkPolicy {
            mode: NetworkMode::None,
            allowed_domains: Vec::new(),
            max_response_bytes: 0,
            max_download_bytes: 0,
            deny_private_networks: true,
        },
        budget_ceiling: BudgetCeiling {
            max_wall_time_ms: Some(300_000),
            max_cost_minor_units: None,
            currency: None,
            max_tokens: None,
            max_child_attempts: Some(0),
            max_concurrency: Some(1),
        },
        budget_enforcement_policy: BudgetEnforcementPolicy::AllowHostMonitored,
        budget_enforcement: BudgetEnforcement::HostMonitored,
        provision_preview_digest: None,
        retention_expires_at: None,
        backup_policy: EnvironmentBackupPolicy::Excluded,
        isolation: IsolationSpec {
            filesystem: FilesystemIsolation::PrivateCopy,
            process: ProcessIsolation::Namespace,
            network: NetworkMode::None,
            write_scope: ResourceScope {
                workspace_id: workspace_id.clone(),
                resource_ids: Vec::new(),
            },
        },
    };
    let initial = domain_environment::new_environment(
        identity,
        config,
        request.recorded_at.clone(),
        request.recorded_at.clone(),
    )
    .map_err(|error| TaskEnvironmentPrepError::Lifecycle(format!("{error:?}")))?;
    let provisioning = match initial
        .request_provision(initial.expected_state())
        .map_err(|error| TaskEnvironmentPrepError::Lifecycle(format!("{error:?}")))?
    {
        LifecycleDecision::Applied(record) => record
            .with_updated_at(request.recorded_at.clone())
            .map_err(|error| TaskEnvironmentPrepError::Lifecycle(format!("{error:?}")))?,
        LifecycleDecision::ReconciliationRequired(_) => {
            return Err(TaskEnvironmentPrepError::Lifecycle(
                "Environment provision request required reconciliation".to_owned(),
            ));
        }
    };

    let create_body = canonical_json_bytes(&json!({
        "environment_id": environment_id.as_str(),
        "runtime_id": runtime_id.as_str(),
        "task_id": task_id.as_str(),
        "action": "create",
    }))?;
    let create_request = EnvironmentCreateRequest::new(
        EnvironmentRequestIdentity::new(
            principal_id.clone(),
            format!("{}:create", request.request_id),
            create_body.clone(),
            content_digest(&create_body),
        )?,
        provisioning.clone(),
        EventDraft {
            event_id: format!("{}:created", request.request_id),
            workspace_id: workspace_id.as_str().to_owned(),
            entity_type: "Environment".into(),
            entity_id: environment_id.as_str().to_owned(),
            origin_runtime_id: runtime_id.as_str().to_owned(),
            entity_revision: provisioning.version(),
            hlc_timestamp: request.recorded_at.clone(),
            correlation_id: format!("{}:create", request.request_id),
            causation_id: None,
            schema_version: 1,
            event_type: "environment.created.v1".into(),
            payload: json!({
                "environment_id": environment_id.as_str(),
                "runtime_id": runtime_id.as_str(),
                "from": "NEW",
                "to": "PROVISIONING",
                "provider_kind": PROVIDER_KIND,
                "lifetime": "TASK_RETAINED"
            }),
            recorded_at: request.recorded_at.clone(),
        },
    )?;
    let created = store.create_environment(create_request)?;
    let current = created.record;

    let ready = match current
        .apply_provision_result(
            current.expected_state(),
            &incarnation_id,
            ProviderProvisionResult::Ready(ProviderReadinessProof {
                environment_id: environment_id.clone(),
                runtime_id: runtime_id.clone(),
                runtime_incarnation_id: incarnation_id.clone(),
                provider_kind: PROVIDER_KIND.to_owned(),
                source_resources: current.config().source_resources.clone(),
                isolation: current.config().isolation.clone(),
                health: EnvironmentHealth::Healthy,
                budget_enforcement: BudgetEnforcement::HostMonitored,
            }),
        )
        .map_err(|error| TaskEnvironmentPrepError::Lifecycle(format!("{error:?}")))?
    {
        LifecycleDecision::Applied(record) => record
            .with_updated_at(request.recorded_at.clone())
            .map_err(|error| TaskEnvironmentPrepError::Lifecycle(format!("{error:?}")))?,
        LifecycleDecision::ReconciliationRequired(_) => {
            return Err(TaskEnvironmentPrepError::Lifecycle(
                "Environment READY transition required reconciliation".to_owned(),
            ));
        }
    };

    let binding = ProviderBindingCommit::new(
        environment_id.clone(),
        runtime_id.clone(),
        incarnation_id,
        PROVIDER_KIND,
        request.provider_locator_ref,
        request.provider_observed_at,
        None,
    )?;
    let ready_body = canonical_json_bytes(&json!({
        "environment_id": environment_id.as_str(),
        "action": "ready",
    }))?;
    let ready_request = EnvironmentLifecycleRequest::new(
        EnvironmentRequestIdentity::new(
            principal_id,
            format!("{}:ready", request.request_id),
            ready_body.clone(),
            content_digest(&ready_body),
        )?,
        environment_id.clone(),
        workspace_id.clone(),
        current.expected_state(),
        ready.clone(),
        Some(binding),
        EventDraft {
            event_id: format!("{}:ready", request.request_id),
            workspace_id: workspace_id.as_str().to_owned(),
            entity_type: "Environment".into(),
            entity_id: environment_id.as_str().to_owned(),
            origin_runtime_id: runtime_id.as_str().to_owned(),
            entity_revision: ready.version(),
            hlc_timestamp: request.recorded_at.clone(),
            correlation_id: format!("{}:ready", request.request_id),
            causation_id: None,
            schema_version: 1,
            event_type: "environment.state.changed.v1".into(),
            payload: json!({
                "environment_id": environment_id.as_str(),
                "runtime_id": runtime_id.as_str(),
                "provider_kind": PROVIDER_KIND,
                "from": "PROVISIONING",
                "to": "READY"
            }),
            recorded_at: request.recorded_at,
        },
    )?;
    let transitioned = store.transition_environment(ready_request)?;
    Ok(TaskEnvironmentPrepResult {
        environment: transitioned.record,
        created: true,
    })
}

fn content_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn canonical_json_bytes(value: &serde_json::Value) -> Result<Vec<u8>, TaskEnvironmentPrepError> {
    serde_json_canonicalizer::to_vec(value).map_err(|error| {
        TaskEnvironmentPrepError::Invalid(format!("canonical JSON encode failed: {error}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use rusqlite::Connection;
    use std::{sync::Arc, time::Duration};
    use storage_core::{BlobPurpose, EnvironmentStore};
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
        WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    // Must be <= SQLite CURRENT_TIMESTAMP so provider binding observed_at is accepted.
    const AT: &str = "2026-10-09T12:00:00.000000000Z";
    const PROVIDER_OBSERVED_AT: &str = "2026-10-09T08:00:00.000000000Z";

    struct TestKeys;
    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([17_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown Environment prep key".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn test_store(directory: &tempfile::TempDir) -> SqliteWorkspaceStore {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict Environment prep fixture");
        }
        SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens")
    }

    fn seed_task_runtime(store: &SqliteWorkspaceStore, directory: &tempfile::TempDir) {
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-prep".to_owned(),
                name: "Prep workspace".to_owned(),
                owner_principal_id: "owner-local".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-prep-workspace".to_owned(),
                    origin_runtime_id: "runtime-prep".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr-prep-workspace".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");
        let connection = Connection::open(directory.path().join("state.sqlite3")).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys");
        connection
            .execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime-prep','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','inc-prep','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('inc-prep','runtime-prep','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-prep','runtime-prep','workspace-prep','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-prep','workspace-prep','profile-prep','runtime-prep','{{}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-prep','workspace-prep',1,1,'READY','binding-prep','[]','NORMAL','{{\"principal_id\":\"owner-local\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-prep','workspace-prep',1,'[]','Prep environment','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner-local\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');"
            ))
            .expect("seed Task Runtime fixture");
    }

    #[test]
    fn provision_task_shared_environment_ready_commits_reusable_ready_row() {
        let directory = tempfile::tempdir().unwrap();
        let store = test_store(&directory);
        seed_task_runtime(&store, &directory);
        let environments = SqliteEnvironmentStore::new(store);
        let first = provision_task_shared_environment_ready(
            &environments,
            TaskEnvironmentPrepRequest {
                workspace_id: "workspace-prep".into(),
                task_id: "task-prep".into(),
                runtime_id: "runtime-prep".into(),
                runtime_incarnation_id: "inc-prep".into(),
                principal_id: "owner-local".into(),
                environment_id: "environment-prep-1".into(),
                request_id: "req-prep-1".into(),
                recorded_at: AT.into(),
                provider_observed_at: PROVIDER_OBSERVED_AT.into(),
                provider_locator_ref: "runtime-local:prep-scope-1".into(),
            },
        )
        .expect("first provision");
        assert!(first.created);
        assert_eq!(first.environment.status(), EnvironmentStatus::Ready);
        assert_eq!(
            first
                .environment
                .identity()
                .owner
                .task_id
                .as_ref()
                .map(|id| id.as_str()),
            Some("task-prep")
        );
        assert_eq!(first.environment.config().provider_kind, PROVIDER_KIND);
        assert_eq!(
            first.environment.config().sharing_scope,
            EnvironmentSharingScope::TaskShared
        );

        let second = provision_task_shared_environment_ready(
            &environments,
            TaskEnvironmentPrepRequest {
                workspace_id: "workspace-prep".into(),
                task_id: "task-prep".into(),
                runtime_id: "runtime-prep".into(),
                runtime_incarnation_id: "inc-prep".into(),
                principal_id: "owner-local".into(),
                environment_id: "environment-prep-1".into(),
                request_id: "req-prep-2".into(),
                recorded_at: AT.into(),
                provider_observed_at: PROVIDER_OBSERVED_AT.into(),
                provider_locator_ref: "runtime-local:prep-scope-2".into(),
            },
        )
        .expect("reuse READY");
        assert!(!second.created);
        assert_eq!(
            second.environment.identity().environment_id.as_str(),
            "environment-prep-1"
        );
        let loaded = environments
            .get_environment("workspace-prep", "environment-prep-1")
            .unwrap()
            .expect("durable READY");
        assert_eq!(loaded.status(), EnvironmentStatus::Ready);
    }

    #[test]
    fn provisioned_ready_environment_accepts_isolation_attestation_for_admit_lookup() {
        use crate::environment_isolation::{
            IsolationAttestation, RuntimeLocalIsolationStore,
        };
        use domain_environment::environment::EnforcementStatus;

        let directory = tempfile::tempdir().unwrap();
        let store = test_store(&directory);
        seed_task_runtime(&store, &directory);
        let environments = SqliteEnvironmentStore::new(store);
        let prepared = provision_task_shared_environment_ready(
            &environments,
            TaskEnvironmentPrepRequest {
                workspace_id: "workspace-prep".into(),
                task_id: "task-prep".into(),
                runtime_id: "runtime-prep".into(),
                runtime_incarnation_id: "inc-prep".into(),
                principal_id: "owner-local".into(),
                environment_id: "environment-prep-2".into(),
                request_id: "req-prep-attest".into(),
                recorded_at: AT.into(),
                provider_observed_at: PROVIDER_OBSERVED_AT.into(),
                provider_locator_ref: "runtime-local:prep-scope-attest".into(),
            },
        )
        .expect("provision READY");
        assert_eq!(prepared.environment.status(), EnvironmentStatus::Ready);

        let isolation_store =
            RuntimeLocalIsolationStore::open(directory.path(), "runtime-prep", "inc-prep")
                .expect("isolation store");
        let attestation = IsolationAttestation {
            environment_id: "environment-prep-2".into(),
            workspace_id: "workspace-prep".into(),
            task_id: "task-prep".into(),
            runtime_id: "runtime-prep".into(),
            runtime_incarnation_id: "inc-prep".into(),
            provider_kind: PROVIDER_KIND.into(),
            provider_version: "test".into(),
            operating_system: "linux".into(),
            operating_system_build: "6.8.0-test".into(),
            normalized_policy_digest: format!("sha256:{}", "a".repeat(64)),
            pinned_input_set_digest: format!("sha256:{}", "b".repeat(64)),
            readable_root_set_digest: format!("sha256:{}", "c".repeat(64)),
            writable_root_set_digest: format!("sha256:{}", "d".repeat(64)),
            filesystem_enforcement: EnforcementStatus::Enforced,
            process_tree_enforcement: EnforcementStatus::Enforced,
            network_enforcement: EnforcementStatus::Enforced,
            resource_limit_enforcement: EnforcementStatus::Enforced,
            observed_at_ms: 1_000,
            expires_at_ms: 60_000,
        };
        isolation_store.store(&attestation).expect("journal attestation");
        let found = isolation_store
            .find_current_for_task("workspace-prep", "task-prep", 2_000)
            .expect("lookup")
            .expect("current attestation");
        assert_eq!(found.environment_id, "environment-prep-2");
        let environment = environments
            .get_environment("workspace-prep", &found.environment_id)
            .unwrap()
            .expect("Environment for attestation");
        assert_eq!(environment.status(), EnvironmentStatus::Ready);
        assert_eq!(
            environment.identity().owner.task_id.as_ref().map(|id| id.as_str()),
            Some("task-prep")
        );
    }
}
