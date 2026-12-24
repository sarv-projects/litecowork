#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::fs;
    use tempfile::tempdir;

    fn digest(bytes: &[u8]) -> String {
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    fn input<'a>(relative_path: &str, bytes: &'a [u8]) -> PinnedInput<'a> {
        PinnedInput {
            workspace_id: "workspace-1".to_owned(),
            resource_id: "resource-1".to_owned(),
            revision_id: "revision-3".to_owned(),
            content_digest: digest(bytes),
            relative_path: relative_path.to_owned(),
            bytes,
        }
    }

    fn limits() -> StagingLimits {
        StagingLimits {
            max_files: 8,
            max_file_bytes: 128,
            max_total_input_bytes: 512,
            max_path_bytes: 240,
        }
    }

    fn task_view_fixture() -> storage_core::TaskView {
        storage_core::TaskView {
            task: storage_core::TaskRecord {
                task_id: "task-1".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                conversation_id: None,
                current_spec_revision: 2,
                current_plan_revision: None,
                status: "READY".to_owned(),
                resume_status: None,
                routine_id: None,
                routine_revision: None,
                automation_id: None,
                automation_occurrence_id: None,
                automation_test_run_id: None,
                origin_coworker_id: None,
                origin_coworker_revision: None,
                lead_agent_binding_id: "agent-1".to_owned(),
                blocking_conditions: Vec::new(),
                priority: "NORMAL".to_owned(),
                created_by: serde_json::Value::Null,
                created_at: "2026-10-09T00:00:00Z".to_owned(),
                updated_at: "2026-10-09T00:00:00Z".to_owned(),
                completed_at: None,
                version: 7,
            },
            current_spec_revision: storage_core::TaskSpecRevisionRecord {
                task_id: "task-1".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                revision: 2,
                parent_revisions: vec![1],
                objective: "Prepare the pinned inputs".to_owned(),
                task_category: None,
                constraints: Vec::new(),
                non_goals: Vec::new(),
                input_refs: Vec::new(),
                workspace_instruction_revision: None,
                required_outputs: Vec::new(),
                acceptance_criteria: Vec::new(),
                approvals_required: Vec::new(),
                budget: None,
                delegation_budget_policy: None,
                lead_failover_policy: serde_json::Value::Null,
                deadline: None,
                source_message_refs: Vec::new(),
                placement_preference: serde_json::Value::Null,
                preferred_lead_agent_binding_id: None,
                authored_by: serde_json::Value::Null,
                created_at: "2026-10-09T00:00:00Z".to_owned(),
                delegation_policy_snapshot: None,
            },
        }
    }

    #[test]
    #[cfg(unix)]
    fn stages_pinned_files_into_read_only_inputs_and_separate_output_root() {
        let temp = tempdir().unwrap();
        let result = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello pinned world")],
            limits(),
        )
        .unwrap();

        assert_eq!(result.status, PreparationStatus::PreparedOnly);
        assert_eq!(
            fs::read(result.input_root.join("docs/README.md")).unwrap(),
            b"hello pinned world"
        );
        assert!(result.output_root.is_dir());
        assert!(
            result
                .input_root
                .join("docs/README.md")
                .metadata()
                .unwrap()
                .permissions()
                .readonly()
        );
        assert_eq!(result.input_file_count, 1);
        assert_eq!(result.input_bytes, 18);
        let prepared_root = result.root.clone();
        result.cleanup().unwrap();
        assert!(!prepared_root.exists());
    }

    #[test]
    #[cfg(windows)]
    fn windows_staging_applies_owner_only_acl_and_separates_outputs() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello pinned world")],
            limits(),
        )
        .unwrap();

        assert_eq!(prepared.status, PreparationStatus::PreparedOnly);
        assert_eq!(
            fs::read(prepared.input_root.join("docs/README.md")).unwrap(),
            b"hello pinned world"
        );
        assert!(prepared.output_root.is_dir());
        assert!(
            prepared
                .input_root
                .join("docs/README.md")
                .metadata()
                .unwrap()
                .permissions()
                .readonly()
        );
        let prepared_root = prepared.root.clone();
        prepared.cleanup().unwrap();
        assert!(!prepared_root.exists());
    }

    #[test]
    #[cfg(windows)]
    fn windows_staging_creates_multiple_files_relative_to_verified_input_root() {
        let temp = tempdir().unwrap();
        let first = input("docs/README.md", b"readme bytes");
        let second_bytes = b"guide bytes";
        let second = PinnedInput {
            workspace_id: "workspace-1".to_owned(),
            resource_id: "resource-2".to_owned(),
            revision_id: "revision-4".to_owned(),
            content_digest: digest(second_bytes),
            relative_path: "docs/guide.md".to_owned(),
            bytes: second_bytes,
        };
        let prepared = stage_inputs(temp.path(), "workspace-1", &[first, second], limits())
            .expect("stage files sharing a nested parent");

        assert_eq!(prepared.input_file_count, 2);
        assert_eq!(
            fs::read(prepared.input_root.join("docs/README.md")).unwrap(),
            b"readme bytes"
        );
        assert_eq!(
            fs::read(prepared.input_root.join("docs/guide.md")).unwrap(),
            b"guide bytes"
        );
        assert!(
            prepared
                .input_root
                .join("docs/README.md")
                .metadata()
                .unwrap()
                .permissions()
                .readonly()
        );
        prepared.cleanup().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn stages_multiple_files_under_the_same_nested_directory() {
        let temp = tempdir().unwrap();
        let first = input("docs/current/README.md", b"readme");
        let mut second = input("docs/current/CHANGELOG.md", b"changes");
        second.resource_id = "resource-2".to_owned();

        let prepared = stage_inputs(temp.path(), "workspace-1", &[first, second], limits())
            .expect("sibling resources should share their staged parent directory");

        assert_eq!(
            fs::read(prepared.input_root.join("docs/current/README.md")).unwrap(),
            b"readme"
        );
        assert_eq!(
            fs::read(prepared.input_root.join("docs/current/CHANGELOG.md")).unwrap(),
            b"changes"
        );
        prepared.cleanup().unwrap();
    }

    #[test]
    fn rejects_digest_mismatch_before_allocating_a_staging_root() {
        let temp = tempdir().unwrap();
        let first = input("docs/first.md", b"valid bytes");
        let mut second = input("docs/second.md", b"changed bytes");
        second.resource_id = "resource-2".to_owned();
        second.content_digest = digest(b"expected bytes");

        let error =
            stage_inputs(temp.path(), "workspace-1", &[first, second], limits()).unwrap_err();
        assert_eq!(error, StagingError::DigestMismatch);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_traversal_absolute_and_platform_ambiguous_paths() {
        let temp = tempdir().unwrap();
        for path in [
            "../escape",
            "/absolute",
            "C:\\escape",
            "CON.txt",
            "name.",
            "a//b",
        ] {
            let err = stage_inputs(temp.path(), "workspace-1", &[input(path, b"x")], limits())
                .unwrap_err();
            assert_eq!(
                err,
                StagingError::InvalidRelativePath(path.to_owned()),
                "{path}"
            );
        }
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_duplicate_paths_even_when_case_differs() {
        let temp = tempdir().unwrap();
        let mut second = input("docs/README.md", b"b");
        second.resource_id = "resource-2".to_owned();
        let error = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("Docs/readme.md", b"a"), second],
            limits(),
        )
        .unwrap_err();
        assert_eq!(error, StagingError::DuplicatePath);
    }

    #[test]
    fn rejects_unicode_casefold_path_aliases_for_cross_platform_staging() {
        let temp = tempdir().unwrap();
        let first = input("σ.txt", b"first");
        let mut second = input("ς.txt", b"second");
        second.resource_id = "resource-2".to_owned();

        assert_eq!(
            stage_inputs(temp.path(), "workspace-1", &[first, second], limits()).unwrap_err(),
            StagingError::DuplicatePath
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_file_path_that_is_parent_of_another_input() {
        let temp = tempdir().unwrap();
        let first = input("node", b"file");
        let mut second = input("node/child.txt", b"child");
        second.resource_id = "resource-2".to_owned();
        assert_eq!(
            stage_inputs(temp.path(), "workspace-1", &[first, second], limits()).unwrap_err(),
            StagingError::DuplicatePath
        );
    }

    #[test]
    fn rejects_inputs_from_another_workspace_before_allocating_root() {
        let temp = tempdir().unwrap();
        let mut pinned = input("README.md", b"body");
        pinned.workspace_id = "foreign-workspace".to_owned();
        assert_eq!(
            stage_inputs(temp.path(), "workspace-1", &[pinned], limits()).unwrap_err(),
            StagingError::InvalidPin
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_duplicate_exact_resource_revision_pin() {
        let temp = tempdir().unwrap();
        let first = input("first.txt", b"one");
        let second = input("second.txt", b"two");
        assert_eq!(
            stage_inputs(temp.path(), "workspace-1", &[first, second], limits()).unwrap_err(),
            StagingError::DuplicatePin
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn enforces_file_and_total_input_limits_before_staging() {
        let temp = tempdir().unwrap();
        let small = StagingLimits {
            max_file_bytes: 4,
            ..limits()
        };
        assert_eq!(
            stage_inputs(
                temp.path(),
                "workspace-1",
                &[input("large", b"12345")],
                small
            )
            .unwrap_err(),
            StagingError::InputLimitExceeded
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);

        let total = StagingLimits {
            max_total_input_bytes: 1,
            ..limits()
        };
        let mut second = input("second", b"x");
        second.resource_id = "resource-2".to_owned();
        assert_eq!(
            stage_inputs(
                temp.path(),
                "workspace-1",
                &[input("first", b"x"), second],
                total,
            )
            .unwrap_err(),
            StagingError::InputLimitExceeded
        );
    }

    #[test]
    #[cfg(unix)]
    fn preparation_result_contains_no_isolation_attestation() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("input", b"x")],
            limits(),
        )
        .unwrap();
        assert_eq!(prepared.status, PreparationStatus::PreparedOnly);
        prepared.cleanup().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn resolves_exact_task_pins_and_uses_store_display_names_for_staging_paths() {
        use serde_json::json;
        use std::sync::Mutex;
        use storage_core::{ResourceSummary, StoreError, StoredResourceContent};

        struct Reader {
            requested: Mutex<Vec<(String, String, String, u64)>>,
            content: StoredResourceContent,
        }

        impl ExactResourceReader for Reader {
            fn read_exact(
                &self,
                workspace_id: &str,
                resource_id: &str,
                revision_id: &str,
                maximum_bytes: u64,
            ) -> Result<Option<StoredResourceContent>, StoreError> {
                self.requested.lock().unwrap().push((
                    workspace_id.to_owned(),
                    resource_id.to_owned(),
                    revision_id.to_owned(),
                    maximum_bytes,
                ));
                Ok(Some(self.content.clone()))
            }
        }

        let bytes = b"pinned historical bytes";
        let reader = Reader {
            requested: Mutex::new(Vec::new()),
            content: StoredResourceContent {
                summary: ResourceSummary {
                    resource_id: "resource-1".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    resource_revision_id: "revision-old".to_owned(),
                    display_name: "Research/notes.md".to_owned(),
                    media_type: "text/markdown".to_owned(),
                    content_digest: digest(bytes),
                    size_bytes: bytes.len() as u64,
                    created_at: "2026-10-09T00:00:00Z".to_owned(),
                },
                content: bytes.to_vec(),
            },
        };
        let mut task = task_view_fixture();
        task.current_spec_revision.input_refs = vec![json!({
            "workspace_id": "workspace-1",
            "resource_id": "resource-1",
            "revision_id": "revision-old"
        })];
        let temp = tempdir().unwrap();

        let prepared = stage_task_spec_inputs(
            &reader,
            &task,
            "workspace-1",
            "task-1",
            7,
            2,
            temp.path(),
            limits(),
        )
        .unwrap();

        assert_eq!(
            reader.requested.lock().unwrap().as_slice(),
            &[(
                "workspace-1".to_owned(),
                "resource-1".to_owned(),
                "revision-old".to_owned(),
                limits().max_file_bytes,
            )]
        );
        assert_eq!(
            fs::read(prepared.input_root.join("Research/notes.md")).unwrap(),
            bytes
        );
        assert_eq!(prepared.status, PreparationStatus::PreparedOnly);
        prepared.cleanup().unwrap();
    }

    #[test]
    fn rejects_unknown_task_pin_fields_before_resource_reads() {
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use storage_core::{StoreError, StoredResourceContent};

        struct Reader(AtomicUsize);
        impl ExactResourceReader for Reader {
            fn read_exact(
                &self,
                _workspace_id: &str,
                _resource_id: &str,
                _revision_id: &str,
                _maximum_bytes: u64,
            ) -> Result<Option<StoredResourceContent>, StoreError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            }
        }

        let reader = Reader(AtomicUsize::new(0));
        let mut task = task_view_fixture();
        task.current_spec_revision.input_refs = vec![json!({
            "workspace_id": "workspace-1",
            "resource_id": "resource-1",
            "revision_id": "revision-1",
            "path": "../../outside"
        })];

        assert_eq!(
            stage_task_spec_inputs(
                &reader,
                &task,
                "workspace-1",
                "task-1",
                7,
                2,
                Path::new("/tmp"),
                limits(),
            )
            .unwrap_err(),
            TaskInputPreparationError::InvalidTaskInput
        );
        assert_eq!(reader.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn rejects_stale_task_version_before_resolving_resources() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use storage_core::{StoreError, StoredResourceContent};

        struct Reader(AtomicUsize);
        impl ExactResourceReader for Reader {
            fn read_exact(
                &self,
                _workspace_id: &str,
                _resource_id: &str,
                _revision_id: &str,
                _maximum_bytes: u64,
            ) -> Result<Option<StoredResourceContent>, StoreError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            }
        }

        let reader = Reader(AtomicUsize::new(0));
        let task = task_view_fixture();
        assert_eq!(
            stage_task_spec_inputs(
                &reader,
                &task,
                "workspace-1",
                "task-1",
                6,
                2,
                Path::new("/tmp"),
                limits(),
            )
            .unwrap_err(),
            TaskInputPreparationError::StaleTaskRevision
        );
        assert_eq!(reader.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn rejects_store_metadata_that_does_not_match_the_pin_before_staging() {
        use serde_json::json;
        use storage_core::{ResourceSummary, StoreError, StoredResourceContent};

        struct Reader(StoredResourceContent);
        impl ExactResourceReader for Reader {
            fn read_exact(
                &self,
                _workspace_id: &str,
                _resource_id: &str,
                _revision_id: &str,
                _maximum_bytes: u64,
            ) -> Result<Option<StoredResourceContent>, StoreError> {
                Ok(Some(self.0.clone()))
            }
        }

        let bytes = b"some other revision";
        let reader = Reader(StoredResourceContent {
            summary: ResourceSummary {
                resource_id: "resource-1".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                resource_revision_id: "revision-new".to_owned(),
                display_name: "notes.md".to_owned(),
                media_type: "text/markdown".to_owned(),
                content_digest: digest(bytes),
                size_bytes: bytes.len() as u64,
                created_at: "2026-10-09T00:00:00Z".to_owned(),
            },
            content: bytes.to_vec(),
        });
        let mut task = task_view_fixture();
        task.current_spec_revision.input_refs = vec![json!({
            "workspace_id": "workspace-1",
            "resource_id": "resource-1",
            "revision_id": "revision-old"
        })];
        let temp = tempdir().unwrap();

        assert_eq!(
            stage_task_spec_inputs(
                &reader,
                &task,
                "workspace-1",
                "task-1",
                7,
                2,
                temp.path(),
                limits(),
            )
            .unwrap_err(),
            TaskInputPreparationError::ResourceMetadataMismatch
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn cleanup_permission_helper_clears_readonly_file_attributes() {
        let temp = tempdir().unwrap();
        let file_path = temp.path().join("readonly.txt");
        fs::write(&file_path, b"test").unwrap();
        let mut permissions = fs::metadata(&file_path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file_path, permissions).unwrap();

        assert!(fs::metadata(&file_path).unwrap().permissions().readonly());
        clear_readonly_files(temp.path()).unwrap();
        assert!(!fs::metadata(&file_path).unwrap().permissions().readonly());
    }

    #[test]
    #[cfg(unix)]
    fn cleanup_restores_only_owner_write_permission_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempdir().unwrap();
        let file_path = temp.path().join("readonly.txt");
        fs::write(&file_path, b"test").unwrap();
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o444)).unwrap();

        clear_readonly_files(temp.path()).unwrap();

        let mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        assert_eq!(mode & 0o022, 0, "cleanup must not grant group/world write");
    }

    #[cfg(all(not(unix), not(windows)))]
    #[test]
    fn non_unix_staging_fails_closed_until_private_acl_is_qualified() {
        let temp = tempdir().unwrap();
        assert_eq!(
            stage_inputs(
                temp.path(),
                "workspace-1",
                &[input("README.md", b"body")],
                limits(),
            )
            .unwrap_err(),
            StagingError::UnsupportedPlatform
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn output_usage_measures_bytes_and_files_in_the_output_root() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello")],
            limits(),
        )
        .unwrap();
        fs::write(prepared.output_root.join("result.txt"), b"0123456789").unwrap();
        fs::create_dir(prepared.output_root.join("nested")).unwrap();
        fs::write(prepared.output_root.join("nested/inner.bin"), b"abc").unwrap();

        let usage = prepared
            .output_usage(OutputScanLimits::new(64))
            .expect("output usage");
        assert_eq!(usage.total_bytes, 13);
        assert_eq!(usage.file_count, 2);
        prepared.cleanup().unwrap();
    }

    #[test]
    fn output_usage_refuses_to_follow_a_symlink_into_the_output_root() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello")],
            limits(),
        )
        .unwrap();
        let outside = temp.path().join("outside.bin");
        fs::write(&outside, b"secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, prepared.output_root.join("escape.bin")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&outside, prepared.output_root.join("escape.bin"))
            .unwrap();

        let error = prepared
            .output_usage(OutputScanLimits::new(64))
            .expect_err("symlinked output entry must not be measured");
        assert!(matches!(error, StagingError::OutputRootSymlink(_)));
        prepared.cleanup().unwrap();
    }

    #[test]
    fn output_usage_is_bounded_by_the_scan_limit() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello")],
            limits(),
        )
        .unwrap();
        for index in 0..5 {
            fs::write(prepared.output_root.join(format!("file-{index}.bin")), b"x").unwrap();
        }

        assert_eq!(
            prepared.output_usage(OutputScanLimits::new(3)).unwrap_err(),
            StagingError::OutputScanLimitExceeded
        );
        prepared.cleanup().unwrap();
    }

    #[test]
    fn output_quota_rejects_an_oversized_output_root() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello")],
            limits(),
        )
        .unwrap();
        fs::write(prepared.output_root.join("result.bin"), vec![0_u8; 64]).unwrap();

        let quota = OutputQuota {
            max_total_bytes: 32,
            max_file_count: 8,
        };
        let error = prepared
            .assert_output_quota(&quota, OutputScanLimits::new(64))
            .expect_err("oversized output root must fail closed");
        assert!(matches!(
            error,
            StagingError::OutputQuotaExceeded {
                limit_bytes: 32,
                observed_bytes: 64,
                ..
            }
        ));

        let generous = OutputQuota {
            max_total_bytes: 4096,
            max_file_count: 8,
        };
        let usage = prepared
            .assert_output_quota(&generous, OutputScanLimits::new(64))
            .expect("within quota");
        assert_eq!(usage.total_bytes, 64);
        prepared.cleanup().unwrap();
    }

    #[test]
    fn file_count_quota_rejects_too_many_output_entries() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello")],
            limits(),
        )
        .unwrap();
        fs::write(prepared.output_root.join("a.bin"), b"x").unwrap();
        fs::write(prepared.output_root.join("b.bin"), b"x").unwrap();

        let quota = OutputQuota {
            max_total_bytes: 4096,
            max_file_count: 1,
        };
        assert!(matches!(
            prepared
                .assert_output_quota(&quota, OutputScanLimits::new(64))
                .unwrap_err(),
            StagingError::OutputQuotaExceeded { limit_files: 1, .. }
        ));
        prepared.cleanup().unwrap();
    }

    #[test]
    fn read_write_no_delete_mode_is_reported_as_not_enforced() {
        // Deletion permission is a property of the parent directory on both POSIX and
        // Windows, so a root that permits creation also permits removal. LiteCowork
        // must report the gap instead of silently downgrading the mode.
        assert_eq!(
            probe_root_mode_support(FileRootMode::ReadWriteNoDelete),
            RootModeSupport::NotEnforced
        );
        assert_eq!(
            probe_root_mode_support(FileRootMode::ReadOnly),
            RootModeSupport::Enforced
        );
        assert_eq!(
            probe_root_mode_support(FileRootMode::ReadWrite),
            RootModeSupport::Enforced
        );
    }

    #[test]
    fn pinned_input_set_digest_changes_with_the_pin_set() {
        let first = input("docs/a.md", b"one");
        let mut second = input("docs/b.md", b"two");
        second.resource_id = "resource-2".to_owned();

        let baseline = digest_pinned_inputs(std::slice::from_ref(&first));
        assert_ne!(
            baseline,
            digest_pinned_inputs(&[first.clone(), second.clone()])
        );

        let mut changed_revision = first.clone();
        changed_revision.revision_id = "revision-4".to_owned();
        assert_ne!(baseline, digest_pinned_inputs(&[changed_revision]));
    }

    #[test]
    fn root_set_digest_is_order_independent_and_excludes_absolute_paths() {
        assert_eq!(
            digest_root_set(&["outputs", "inputs"]),
            digest_root_set(&["inputs", "outputs"])
        );
        assert_ne!(
            digest_root_set(&["inputs"]),
            digest_root_set(&["inputs", "outputs"])
        );
        // Absolute host paths must never enter an attestation digest.
        assert_eq!(
            digest_root_set(&["/workspace/inputs"]),
            digest_root_set(&["workspace/inputs"])
        );
    }

    #[test]
    fn canonical_json_digest_ignores_object_key_order() {
        let left = serde_json::json!({"b": 2, "a": 1});
        let right = serde_json::json!({"a": 1, "b": 2});
        assert_eq!(
            digest_of_canonical_json(&left),
            digest_of_canonical_json(&right)
        );
        assert_ne!(
            digest_of_canonical_json(&left),
            digest_of_canonical_json(&serde_json::json!({"a": 1, "b": 3}))
        );
    }

    #[test]
    fn canonical_json_digest_length_prefixes_strings_against_separator_collision() {
        assert_ne!(
            digest_of_canonical_json(&serde_json::json!(["a,sb"])),
            digest_of_canonical_json(&serde_json::json!(["a", "b"]))
        );
        assert_ne!(
            digest_of_canonical_json(&serde_json::json!("a,sb")),
            digest_of_canonical_json(&serde_json::json!(["a", "b"]))
        );
    }

    #[test]
    fn prepared_environment_publishes_digests_without_host_paths() {
        let temp = tempdir().unwrap();
        let prepared = stage_inputs(
            temp.path(),
            "workspace-1",
            &[input("docs/README.md", b"hello")],
            limits(),
        )
        .unwrap();

        assert!(prepared.input_set_digest.starts_with("sha256:"));
        assert!(prepared.readable_root_set_digest.starts_with("sha256:"));
        assert!(prepared.writable_root_set_digest.starts_with("sha256:"));
        assert_ne!(
            prepared.readable_root_set_digest,
            prepared.writable_root_set_digest
        );
        let rendered = format!(
            "{}|{}|{}",
            prepared.input_set_digest,
            prepared.readable_root_set_digest,
            prepared.writable_root_set_digest
        );
        assert!(!rendered.contains(temp.path().to_string_lossy().as_ref()));
        prepared.cleanup().unwrap();
    }
}
