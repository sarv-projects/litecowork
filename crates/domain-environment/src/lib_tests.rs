#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::{
        AttemptId, BudgetCeiling, EnvironmentClass, EnvironmentOwner, FilesystemIsolation,
        NetworkMode, NetworkPolicy, PrincipalId, ProcessIsolation, ResourceId, ResourceLimits,
        ResourceRevisionId, ResourceScope, TaskId, WorkspaceId,
    };

    fn id<T>(
        value: &str,
        constructor: impl FnOnce(String) -> Result<T, crate::environment::EnvironmentValidationError>,
    ) -> T {
        constructor(value.to_owned()).unwrap()
    }

    fn identity() -> EnvironmentIdentity {
        EnvironmentIdentity {
            environment_id: id("env-1", EnvironmentId::new),
            runtime_id: id("runtime-1", RuntimeId::new),
            owner_workspace_id: id("workspace-1", WorkspaceId::new),
            created_by_incarnation_id: None,
            owner: EnvironmentOwner {
                task_id: None,
                attempt_id: None,
                coworker_id: None,
                principal_id: None,
            },
        }
    }

    fn config() -> EnvironmentConfig {
        EnvironmentConfig {
            name: "Workspace Environment".to_owned(),
            provider_kind: "local-workspace".to_owned(),
            class: EnvironmentClass::LocalWorkspace,
            lifetime: EnvironmentLifetime::WorkspacePersistent,
            sharing_scope: EnvironmentSharingScope::WorkspaceShared,
            source_resources: vec![PinnedSourceResource {
                resource_id: id("resource-1", ResourceId::new),
                revision_id: id("revision-1", ResourceRevisionId::new),
                content_digest: format!("sha256:{}", "a".repeat(64)),
            }],
            resource_limits: ResourceLimits {
                cpu_millis: 1000,
                memory_bytes: 1024,
                storage_bytes: 4096,
                max_processes: Some(4),
                max_lifetime_seconds: Some(3600),
            },
            network_policy: NetworkPolicy {
                mode: NetworkMode::None,
                allowed_domains: vec![],
                max_response_bytes: 0,
                max_download_bytes: 0,
                deny_private_networks: true,
            },
            budget_ceiling: BudgetCeiling {
                max_wall_time_ms: Some(60000),
                max_cost_minor_units: None,
                currency: None,
                max_tokens: None,
                max_child_attempts: None,
                max_concurrency: Some(1),
            },
            budget_enforcement_policy: BudgetEnforcementPolicy::RequireProviderEnforced,
            budget_enforcement: BudgetEnforcement::ProviderEnforced,
            provision_preview_digest: Some(format!("sha256:{}", "b".repeat(64))),
            retention_expires_at: None,
            backup_policy: crate::environment::EnvironmentBackupPolicy::Excluded,
            isolation: IsolationSpec {
                filesystem: FilesystemIsolation::PrivateCopy,
                process: ProcessIsolation::Container,
                network: NetworkMode::None,
                write_scope: ResourceScope {
                    workspace_id: id("workspace-1", WorkspaceId::new),
                    resource_ids: vec![],
                },
            },
        }
    }

    fn record() -> EnvironmentRecord {
        new_environment(
            identity(),
            config(),
            "2026-10-09T00:00:00Z",
            "2026-10-09T00:00:00Z",
        )
        .unwrap()
    }
    fn applied(decision: Result<LifecycleDecision, EnvironmentError>) -> EnvironmentRecord {
        match decision.unwrap() {
            LifecycleDecision::Applied(record) => record,
            LifecycleDecision::ReconciliationRequired(_) => panic!("unexpected reconciliation"),
        }
    }
    fn provisioning() -> EnvironmentRecord {
        let record = record();
        applied(record.request_provision(record.expected_state()))
    }
    fn proof(record: &EnvironmentRecord) -> ProviderReadinessProof {
        ProviderReadinessProof {
            environment_id: record.identity().environment_id.clone(),
            runtime_id: record.identity().runtime_id.clone(),
            runtime_incarnation_id: incarnation(),
            provider_kind: record.config().provider_kind.clone(),
            source_resources: record.config().source_resources.clone(),
            isolation: record.config().isolation.clone(),
            health: EnvironmentHealth::Healthy,
            budget_enforcement: BudgetEnforcement::ProviderEnforced,
        }
    }
    fn incarnation() -> RuntimeIncarnationId {
        id("incarnation-1", RuntimeIncarnationId::new)
    }
    fn ready() -> EnvironmentRecord {
        let pending = provisioning();
        applied(pending.apply_provision_result(
            pending.expected_state(),
            &incarnation(),
            ProviderProvisionResult::Ready(proof(&pending)),
        ))
    }
    fn suspended() -> EnvironmentRecord {
        let ready = ready();
        let checkpointing =
            applied(ready.request_suspend(ready.expected_state(), LifecycleHolds::default()));
        applied(checkpointing.apply_suspend_result(
            checkpointing.expected_state(),
            ProviderSuspendResult::Suspended,
        ))
    }
    fn destroying() -> EnvironmentRecord {
        let ready = ready();
        applied(ready.request_destroy(
            ready.expected_state(),
            LifecycleHolds::default(),
            true,
            true,
        ))
    }

    #[test]
    fn configuration_enforces_scope_owner_lifetime_and_workspace() {
        let mut invalid = identity();
        let mut cfg = config();
        cfg.sharing_scope = EnvironmentSharingScope::TaskShared;
        cfg.lifetime = EnvironmentLifetime::TaskRetained;
        cfg.provision_preview_digest = None;
        assert_eq!(
            validate_configuration(&invalid, &cfg),
            Err(EnvironmentError::InvalidOwner)
        );
        invalid.owner.task_id = Some(id("task-1", TaskId::new));
        assert_eq!(validate_configuration(&invalid, &cfg), Ok(()));
        invalid.owner.attempt_id = Some(id("attempt-1", AttemptId::new));
        assert_eq!(
            validate_configuration(&invalid, &cfg),
            Err(EnvironmentError::InvalidOwner)
        );
        cfg.sharing_scope = EnvironmentSharingScope::AttemptPrivate;
        cfg.lifetime = EnvironmentLifetime::Attempt;
        assert_eq!(validate_configuration(&invalid, &cfg), Ok(()));
        cfg.isolation.write_scope.workspace_id = id("other", WorkspaceId::new);
        assert_eq!(
            validate_configuration(&invalid, &cfg),
            Err(EnvironmentError::InvalidOwner)
        );
    }

    #[test]
    fn coworker_and_user_scope_rules_are_explicit() {
        let mut owner = identity();
        owner.owner.coworker_id = Some(id("coworker-1", CoworkerId::new));
        let mut cfg = config();
        cfg.sharing_scope = EnvironmentSharingScope::CoworkerPrivate;
        cfg.provision_preview_digest = Some(format!("sha256:{}", "b".repeat(64)));
        assert_eq!(validate_configuration(&owner, &cfg), Ok(()));
        cfg.lifetime = EnvironmentLifetime::TaskRetained;
        cfg.provision_preview_digest = None;
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::InvalidOwner)
        );
        cfg = config();
        cfg.sharing_scope = EnvironmentSharingScope::UserShared;
        owner.owner = EnvironmentOwner {
            task_id: None,
            attempt_id: None,
            coworker_id: None,
            principal_id: Some(id("principal", PrincipalId::new)),
        };
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::UserSharedUnavailable)
        );
    }

    #[test]
    fn sharing_scope_change_requires_suspended_persistent_environment_without_holds() {
        let mut owner = identity();
        owner.owner.task_id = None;
        owner.owner.coworker_id = Some(id("coworker-1", CoworkerId::new));
        let mut cfg = config();
        cfg.lifetime = EnvironmentLifetime::WorkspacePersistent;
        cfg.sharing_scope = EnvironmentSharingScope::CoworkerPrivate;
        cfg.provision_preview_digest = Some(format!("sha256:{}", "b".repeat(64)));
        let suspended = restore_environment(
            owner,
            cfg,
            EnvironmentStatus::Suspended,
            EnvironmentHealth::Healthy,
            "2026-10-09T00:00:00Z",
            "2026-10-09T00:00:00Z",
            4,
        )
        .unwrap();

        let changed = change_sharing_scope(
            &suspended,
            ExpectedState {
                version: 4,
                status: EnvironmentStatus::Suspended,
            },
            EnvironmentSharingScope::WorkspaceShared,
            None,
            LifecycleHolds::default(),
            "2026-10-09T00:01:00Z",
        )
        .unwrap();

        assert_eq!(changed.version(), 5);
        assert_eq!(changed.status(), EnvironmentStatus::Suspended);
        assert_eq!(
            changed.config().sharing_scope,
            EnvironmentSharingScope::WorkspaceShared
        );
        assert_eq!(changed.identity().owner.coworker_id, None);
        assert_eq!(changed.updated_at(), "2026-10-09T00:01:00Z");

        let coworker = change_sharing_scope(
            &changed,
            changed.expected_state(),
            EnvironmentSharingScope::CoworkerPrivate,
            Some(id("coworker-2", CoworkerId::new)),
            LifecycleHolds::default(),
            "2026-10-09T00:02:00Z",
        )
        .unwrap();
        assert_eq!(
            coworker.config().sharing_scope,
            EnvironmentSharingScope::CoworkerPrivate
        );
        assert_eq!(
            coworker
                .identity()
                .owner
                .coworker_id
                .as_ref()
                .unwrap()
                .as_str(),
            "coworker-2"
        );
    }

    #[test]
    fn sharing_scope_change_rejects_active_status_invalid_target_and_each_hold() {
        let suspended = persistent_coworker_environment(EnvironmentStatus::Suspended);
        let expected = suspended.expected_state();
        let held = [
            LifecycleHolds {
                active_attempts: 1,
                ..LifecycleHolds::default()
            },
            LifecycleHolds {
                unsettled_invocations: 1,
                ..LifecycleHolds::default()
            },
            LifecycleHolds {
                unsettled_control_leases: 1,
                ..LifecycleHolds::default()
            },
            LifecycleHolds {
                checkpoint_holds: 1,
                ..LifecycleHolds::default()
            },
            LifecycleHolds {
                unresolved_effects: 1,
                ..LifecycleHolds::default()
            },
        ];
        for holds in held {
            assert!(
                change_sharing_scope(
                    &suspended,
                    expected,
                    EnvironmentSharingScope::WorkspaceShared,
                    None,
                    holds,
                    "2026-10-09T00:01:00Z",
                )
                .is_err()
            );
        }
        assert!(
            change_sharing_scope(
                &persistent_coworker_environment(EnvironmentStatus::Ready),
                expected,
                EnvironmentSharingScope::WorkspaceShared,
                None,
                LifecycleHolds::default(),
                "2026-10-09T00:01:00Z",
            )
            .is_err()
        );
        assert!(
            change_sharing_scope(
                &suspended,
                expected,
                EnvironmentSharingScope::UserShared,
                None,
                LifecycleHolds::default(),
                "2026-10-09T00:01:00Z",
            )
            .is_err()
        );
        assert!(
            change_sharing_scope(
                &suspended,
                expected,
                EnvironmentSharingScope::CoworkerPrivate,
                Some(id("coworker-2", CoworkerId::new)),
                LifecycleHolds::default(),
                "2026-10-09T00:01:00Z",
            )
            .is_err()
        );
    }

    fn persistent_coworker_environment(status: EnvironmentStatus) -> EnvironmentRecord {
        let mut owner = identity();
        owner.owner.task_id = None;
        owner.owner.coworker_id = Some(id("coworker-1", CoworkerId::new));
        let mut cfg = config();
        cfg.lifetime = EnvironmentLifetime::WorkspacePersistent;
        cfg.sharing_scope = EnvironmentSharingScope::CoworkerPrivate;
        cfg.provision_preview_digest = Some(format!("sha256:{}", "b".repeat(64)));
        restore_environment(
            owner,
            cfg,
            status,
            EnvironmentHealth::Healthy,
            "2026-10-09T00:00:00Z",
            "2026-10-09T00:00:00Z",
            4,
        )
        .unwrap()
    }

    #[test]
    fn cost_budget_requires_valid_currency_and_enforcement() {
        let owner = identity();
        let mut cfg = config();
        cfg.budget_ceiling.max_cost_minor_units = Some(1);
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::CostBudgetMissingCurrency)
        );
        cfg.budget_ceiling.currency = Some("usd".into());
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::CostBudgetMissingCurrency)
        );
        cfg.budget_ceiling.currency = Some("USD".into());
        cfg.budget_enforcement = BudgetEnforcement::HostMonitored;
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::BudgetEnforcementUnavailable)
        );
        cfg.budget_enforcement_policy = BudgetEnforcementPolicy::AllowHostMonitored;
        assert_eq!(validate_configuration(&owner, &cfg), Ok(()));
    }

    #[test]
    fn source_digest_and_private_network_denial_are_validated() {
        let owner = identity();
        let mut cfg = config();
        cfg.source_resources[0].content_digest = "sha256:bad".to_owned();
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::InvalidSourcePin)
        );
        cfg = config();
        cfg.network_policy.deny_private_networks = false;
        assert_eq!(
            validate_configuration(&owner, &cfg),
            Err(EnvironmentError::InvalidNetworkPolicy)
        );
    }

    #[test]
    fn restore_revalidates_configuration_and_positive_version() {
        let owner = identity();
        let cfg = config();
        assert!(
            restore_environment(
                owner.clone(),
                cfg.clone(),
                EnvironmentStatus::Ready,
                EnvironmentHealth::Healthy,
                "2026-10-09T00:00:00Z",
                "2026-10-09T00:00:00Z",
                0
            )
            .is_err()
        );
        let mut invalid = cfg;
        invalid.sharing_scope = EnvironmentSharingScope::UserShared;
        assert_eq!(
            restore_environment(
                owner,
                invalid,
                EnvironmentStatus::Ready,
                EnvironmentHealth::Healthy,
                "2026-10-09T00:00:00Z",
                "2026-10-09T00:00:00Z",
                1
            ),
            Err(EnvironmentError::UserSharedUnavailable)
        );
    }

    #[test]
    fn updated_at_stamping_rejects_blank_and_preserves_canonical_fields() {
        let mut scoped_identity = identity();
        scoped_identity.owner.task_id = Some(id("task-1", TaskId::new));
        let mut scoped_config = config();
        scoped_config.lifetime = EnvironmentLifetime::TaskRetained;
        scoped_config.sharing_scope = EnvironmentSharingScope::TaskShared;
        scoped_config.provision_preview_digest = None;
        let scoped = new_environment(
            scoped_identity,
            scoped_config,
            "2026-10-09T00:00:00Z",
            "2026-10-09T00:00:00Z",
        )
        .unwrap();
        let scoped = applied(scoped.request_provision(scoped.expected_state()));
        let scoped = scoped.with_updated_at("2026-10-09T00:00:05Z").unwrap();
        assert_eq!(scoped.updated_at(), "2026-10-09T00:00:05Z");
        assert_eq!(scoped.created_at(), "2026-10-09T00:00:00Z");
        assert!(scoped.with_updated_at(" ").is_err());
    }

    #[test]
    fn canonical_record_retains_all_added_v11_environment_metadata() {
        let mut identity = identity();
        identity.created_by_incarnation_id =
            Some(id("runtime-incarnation-1", RuntimeIncarnationId::new));
        let mut config = config();
        config.name = "Pinned workspace environment".to_owned();
        config.retention_expires_at = Some("2026-10-12T00:00:00Z".to_owned());
        config.backup_policy = crate::environment::EnvironmentBackupPolicy::IncludeCheckpoints;
        let record = new_environment(
            identity,
            config,
            "2026-10-09T00:00:00Z",
            "2026-10-09T00:00:01Z",
        )
        .unwrap();

        let expected_preview_digest = format!("sha256:{}", "b".repeat(64));
        assert_eq!(record.config().name, "Pinned workspace environment");
        assert_eq!(
            record.config().provision_preview_digest.as_deref(),
            Some(expected_preview_digest.as_str())
        );
        assert_eq!(
            record.config().retention_expires_at.as_deref(),
            Some("2026-10-12T00:00:00Z")
        );
        assert_eq!(
            record.config().backup_policy,
            crate::environment::EnvironmentBackupPolicy::IncludeCheckpoints
        );
        assert_eq!(
            record
                .identity()
                .created_by_incarnation_id
                .as_ref()
                .unwrap()
                .as_str(),
            "runtime-incarnation-1"
        );
        assert_eq!(record.created_at(), "2026-10-09T00:00:00Z");
        assert_eq!(record.updated_at(), "2026-10-09T00:00:01Z");
        let next = applied(record.request_provision(record.expected_state()));
        assert_eq!(next.created_at(), record.created_at());
        assert_eq!(next.updated_at(), record.updated_at());
        assert_eq!(next.identity(), record.identity());
        assert_eq!(next.config(), record.config());
    }

    #[test]
    fn provision_success_requires_exact_provider_source_isolation_and_budget_proof() {
        let pending = provisioning();
        let original_config = pending.config().clone();
        let invalid_proofs = [
            {
                let mut p = proof(&pending);
                p.environment_id = id("other-env", EnvironmentId::new);
                p
            },
            {
                let mut p = proof(&pending);
                p.runtime_id = id("other-runtime", RuntimeId::new);
                p
            },
            {
                let mut p = proof(&pending);
                p.runtime_incarnation_id = id("stale-incarnation", RuntimeIncarnationId::new);
                p
            },
            {
                let mut p = proof(&pending);
                p.provider_kind = "other-provider".to_owned();
                p
            },
            {
                let mut p = proof(&pending);
                p.source_resources.clear();
                p
            },
            {
                let mut p = proof(&pending);
                p.isolation.network = NetworkMode::Default;
                p
            },
            {
                let mut p = proof(&pending);
                p.health = EnvironmentHealth::Degraded;
                p
            },
            {
                let mut p = proof(&pending);
                p.budget_enforcement = BudgetEnforcement::HostMonitored;
                p
            },
        ];
        for bad_proof in invalid_proofs {
            let decision = pending
                .apply_provision_result(
                    pending.expected_state(),
                    &incarnation(),
                    ProviderProvisionResult::Ready(bad_proof),
                )
                .unwrap();
            assert_eq!(
                decision,
                LifecycleDecision::ReconciliationRequired(pending.clone())
            );
            assert_eq!(pending.status(), EnvironmentStatus::Provisioning);
            assert_eq!(pending.config(), &original_config);
        }
    }

    #[test]
    fn definite_provision_failure_is_terminal_for_readiness() {
        let pending = provisioning();
        let failed = applied(pending.apply_provision_result(
            pending.expected_state(),
            &incarnation(),
            ProviderProvisionResult::Failed,
        ));
        assert_eq!(failed.status(), EnvironmentStatus::Failed);
        assert_eq!(failed.health(), EnvironmentHealth::Unknown);
    }

    #[test]
    fn ambiguous_provision_does_not_claim_ready_or_failed() {
        let pending = provisioning();
        assert_eq!(
            pending
                .apply_provision_result(
                    pending.expected_state(),
                    &incarnation(),
                    ProviderProvisionResult::Ambiguous
                )
                .unwrap(),
            LifecycleDecision::ReconciliationRequired(pending.clone())
        );
        assert_eq!(pending.status(), EnvironmentStatus::Provisioning);
    }

    #[test]
    fn stale_status_and_version_cas_rejects_commands() {
        let ready = ready();
        assert!(matches!(
            ready.request_suspend(
                ExpectedState {
                    version: ready.version() - 1,
                    status: ready.status()
                },
                LifecycleHolds::default()
            ),
            Err(EnvironmentError::StaleState { .. })
        ));
        assert!(matches!(
            ready.request_suspend(
                ExpectedState {
                    version: ready.version(),
                    status: EnvironmentStatus::Busy
                },
                LifecycleHolds::default()
            ),
            Err(EnvironmentError::StaleState { .. })
        ));
    }

    #[test]
    fn storage_transition_validator_rejects_config_rewrite_and_illegal_edges() {
        let current = ready();
        let expected = current.expected_state();
        let valid = match current
            .request_suspend(expected, LifecycleHolds::default())
            .unwrap()
        {
            LifecycleDecision::Applied(record) => record,
            LifecycleDecision::ReconciliationRequired(_) => unreachable!(),
        };
        assert_eq!(
            validate_transition_proposal(&current, expected, &valid),
            Ok(())
        );

        let mut changed_config = current.config().clone();
        changed_config.provider_kind = "other-provider".to_owned();
        let rewritten = restore_environment(
            current.identity().clone(),
            changed_config,
            EnvironmentStatus::Checkpointing,
            current.health(),
            current.created_at(),
            current.updated_at(),
            current.version() + 1,
        )
        .unwrap();
        assert_eq!(
            validate_transition_proposal(&current, expected, &rewritten),
            Err(EnvironmentError::ImmutableConfigurationChanged)
        );

        let illegal = restore_environment(
            current.identity().clone(),
            current.config().clone(),
            EnvironmentStatus::Destroyed,
            current.health(),
            current.created_at(),
            current.updated_at(),
            current.version() + 1,
        )
        .unwrap();
        assert!(matches!(
            validate_transition_proposal(&current, expected, &illegal),
            Err(EnvironmentError::InvalidTransition { .. })
        ));
    }

    fn hold(index: usize) -> LifecycleHolds {
        let mut holds = LifecycleHolds::default();
        match index {
            0 => holds.active_attempts = 1,
            1 => holds.unsettled_invocations = 1,
            2 => holds.unsettled_control_leases = 1,
            3 => holds.checkpoint_holds = 1,
            4 => holds.unresolved_effects = 1,
            _ => unreachable!(),
        }
        holds
    }

    #[test]
    fn every_active_or_unsettled_hold_denies_suspend_and_destroy() {
        let ready = ready();
        for index in 0..5 {
            let holds = hold(index);
            assert_eq!(
                ready.request_suspend(ready.expected_state(), holds),
                Err(EnvironmentError::LifecycleHeld(holds))
            );
            assert_eq!(
                ready.request_destroy(ready.expected_state(), holds, true, true),
                Err(EnvironmentError::LifecycleHeld(holds))
            );
        }
    }

    #[test]
    fn resume_and_all_provider_result_paths_obey_state_machine() {
        let suspended = suspended();
        let hold = LifecycleHolds {
            unresolved_effects: 1,
            ..LifecycleHolds::default()
        };
        assert_eq!(
            suspended.request_resume(suspended.expected_state(), hold),
            Err(EnvironmentError::LifecycleHeld(hold))
        );
        let checkpointing =
            applied(ready().request_suspend(ready().expected_state(), LifecycleHolds::default()));
        let failed = applied(checkpointing.apply_suspend_result(
            checkpointing.expected_state(),
            ProviderSuspendResult::Failed,
        ));
        assert_eq!(failed.status(), EnvironmentStatus::Failed);
        assert!(matches!(
            failed.request_resume(failed.expected_state(), LifecycleHolds::default()),
            Err(EnvironmentError::InvalidTransition { .. })
        ));
        let busy = restore_environment(
            identity(),
            config(),
            EnvironmentStatus::Busy,
            EnvironmentHealth::Healthy,
            "2026-10-09T00:00:00Z",
            "2026-10-09T00:00:00Z",
            4,
        )
        .unwrap();
        assert!(matches!(
            busy.request_destroy(busy.expected_state(), LifecycleHolds::default(), true, true),
            Err(EnvironmentError::InvalidTransition { .. })
        ));
    }

    #[test]
    fn suspend_has_checkpointing_intermediate_and_ambiguous_result_stays_there() {
        let ready = ready();
        let checkpointing =
            applied(ready.request_suspend(ready.expected_state(), LifecycleHolds::default()));
        assert_eq!(checkpointing.status(), EnvironmentStatus::Checkpointing);
        assert_eq!(checkpointing.version(), ready.version() + 1);
        assert_eq!(
            checkpointing
                .apply_suspend_result(
                    checkpointing.expected_state(),
                    ProviderSuspendResult::Ambiguous
                )
                .unwrap(),
            LifecycleDecision::ReconciliationRequired(checkpointing.clone())
        );
        let suspended = applied(checkpointing.apply_suspend_result(
            checkpointing.expected_state(),
            ProviderSuspendResult::Suspended,
        ));
        assert_eq!(suspended.status(), EnvironmentStatus::Suspended);
        assert_eq!(suspended.version(), checkpointing.version() + 1);
    }

    #[test]
    fn resume_revalidates_as_provisioning_and_carries_no_execution_authority() {
        let suspended = suspended();
        let provisioning = applied(
            suspended.request_resume(suspended.expected_state(), LifecycleHolds::default()),
        );
        assert_eq!(provisioning.status(), EnvironmentStatus::Provisioning);
        let resumed = applied(provisioning.apply_provision_result(
            provisioning.expected_state(),
            &incarnation(),
            ProviderProvisionResult::Ready(proof(&provisioning)),
        ));
        assert_eq!(resumed.status(), EnvironmentStatus::Ready);
        assert_eq!(resumed.config(), suspended.config());
    }

    #[test]
    fn destroy_denies_retention_and_uncommitted_output_holds() {
        let ready = ready();
        assert_eq!(
            ready.request_destroy(
                ready.expected_state(),
                LifecycleHolds::default(),
                false,
                true
            ),
            Err(EnvironmentError::RetentionDisallowsDestroy)
        );
        assert_eq!(
            ready.request_destroy(
                ready.expected_state(),
                LifecycleHolds::default(),
                true,
                false
            ),
            Err(EnvironmentError::RequiredOutputsUncommitted)
        );
    }

    #[test]
    fn ambiguous_destroy_keeps_destroying_and_requires_reconciliation() {
        let destroying = destroying();
        let before = destroying.clone();
        assert_eq!(
            destroying
                .apply_destroy_result(
                    destroying.expected_state(),
                    ProviderDestroyResult::Ambiguous
                )
                .unwrap(),
            LifecycleDecision::ReconciliationRequired(before.clone())
        );
        assert_eq!(before.status(), EnvironmentStatus::Destroying);
        assert_ne!(before.status(), EnvironmentStatus::Destroyed);
    }

    #[test]
    fn only_positive_absence_proof_marks_destroyed_and_terminal() {
        let destroying = destroying();
        let destroyed = applied(destroying.apply_destroy_result(
            destroying.expected_state(),
            ProviderDestroyResult::ConfirmedAbsent,
        ));
        assert_eq!(destroyed.status(), EnvironmentStatus::Destroyed);
        assert_eq!(destroyed.version(), destroying.version() + 1);
        assert!(matches!(
            destroyed.apply_destroy_result(
                destroyed.expected_state(),
                ProviderDestroyResult::ConfirmedAbsent
            ),
            Err(EnvironmentError::InvalidTransition { .. })
        ));
    }

    #[test]
    fn definite_cleanup_failure_is_visible_and_not_destroyed() {
        let destroying = destroying();
        let failed = applied(
            destroying
                .apply_destroy_result(destroying.expected_state(), ProviderDestroyResult::Failed),
        );
        assert_eq!(failed.status(), EnvironmentStatus::Failed);
        assert_eq!(failed.health(), EnvironmentHealth::Unknown);
    }
}
