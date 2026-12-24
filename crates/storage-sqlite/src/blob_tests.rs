#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::sync::Arc;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    fn private_tempdir() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temporary blob directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                .expect("restrict temporary blob root");
        }
        directory
    }

    #[cfg(unix)]
    fn fail_nth_sync_for_directory(
        path: &Path,
        fail_on_match: usize,
    ) -> impl Fn(&File) -> Result<(), StoreError> + Send + Sync + 'static {
        use std::os::unix::fs::MetadataExt;

        let target = fs::metadata(path).expect("sync target metadata");
        let target_device = target.dev();
        let target_inode = target.ino();
        let matching_syncs = Arc::new(AtomicUsize::new(0));
        move |directory| {
            let metadata = directory.metadata().map_err(io_error)?;
            if metadata.dev() == target_device && metadata.ino() == target_inode {
                let ordinal = matching_syncs.fetch_add(1, Ordering::SeqCst);
                if ordinal == fail_on_match {
                    return Err(StoreError::Io("injected directory sync failure".to_owned()));
                }
            }
            directory.sync_all().map_err(io_error)
        }
    }

    #[derive(Clone)]
    struct FixedKeys;

    impl WorkspaceBlobKeyProvider for FixedKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([7_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown key version".to_owned()));
            }
            self.current_key("workspace", BlobPurpose::AggregateState)
        }
    }

    struct MissingKeys;

    impl WorkspaceBlobKeyProvider for MissingKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Err(StoreError::Blob("workspace key unavailable".to_owned()))
        }

        fn key_by_version(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
            _version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Err(StoreError::Blob("workspace key unavailable".to_owned()))
        }
    }

    struct WorkspaceScopedKeys;

    impl WorkspaceBlobKeyProvider for WorkspaceScopedKeys {
        fn current_key(
            &self,
            workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new(Sha256::digest(workspace_id.as_bytes()).into()),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    #[test]
    fn encrypted_blobs_round_trip_and_are_workspace_scoped() {
        let directory = private_tempdir();
        let store = Arc::new(FileBlobStore::new(directory.path(), FixedKeys));
        let blob = store
            .put(
                "workspace-a",
                BlobPurpose::AggregateState,
                br#"{"value":1}"#,
                "application/json",
            )
            .expect("blob committed");

        assert_eq!(
            store
                .get("workspace-a", BlobPurpose::AggregateState, &blob)
                .expect("blob read"),
            br#"{"value":1}"#
        );
        assert!(matches!(
            store.get("workspace-b", BlobPurpose::AggregateState, &blob),
            Err(StoreError::NotFound)
        ));
        assert_eq!(blob.digest, digest(br#"{"value":1}"#));
    }

    #[test]
    fn unavailable_key_provider_fails_closed_without_plaintext_blob() {
        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), MissingKeys);
        assert!(matches!(
            store.put("workspace-a", BlobPurpose::Artifact, b"secret", MEDIA_TYPE),
            Err(StoreError::Blob(_))
        ));
        assert_eq!(
            fs::read_dir(directory.path()).expect("blob root").count(),
            0
        );

        let encrypted_store = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = encrypted_store
            .put("workspace-a", BlobPurpose::Artifact, b"secret", MEDIA_TYPE)
            .expect("write ciphertext while key is available");
        let unavailable_store = FileBlobStore::new(directory.path(), MissingKeys);
        assert!(matches!(
            unavailable_store.get("workspace-a", BlobPurpose::Artifact, &blob),
            Err(StoreError::Blob(_))
        ));
    }

    #[test]
    fn resource_index_tokens_are_stable_and_workspace_scoped() {
        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), WorkspaceScopedKeys);
        let (version, token) = store
            .resource_index_token("workspace-a", None, "architecture")
            .expect("token from OS-style workspace key provider");
        let (same_version, same_token) = store
            .resource_index_token("workspace-a", Some(version), "architecture")
            .expect("token remains stable for the key version");
        let (_, other_workspace_token) = store
            .resource_index_token("workspace-b", None, "architecture")
            .expect("different Workspace has a different scoped key");

        assert_eq!(version, same_version);
        assert_eq!(token, same_token);
        assert_ne!(token, other_workspace_token);
        assert_eq!(token.len(), 64);
    }

    #[test]
    fn rejects_wrong_purpose_and_corrupted_ciphertext() {
        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = store
            .put(
                "workspace-a",
                BlobPurpose::AggregateState,
                b"state",
                MEDIA_TYPE,
            )
            .expect("blob committed");

        let wrong_purpose = store.get("workspace-a", BlobPurpose::Artifact, &blob);
        assert!(matches!(wrong_purpose, Err(StoreError::NotFound)));
        let unused_purpose_path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
            .expect("unused-purpose path");
        assert!(
            !unused_purpose_path
                .parent()
                .expect("unused-purpose parent")
                .exists()
        );

        let path = store
            .object_path("workspace-a", BlobPurpose::AggregateState, &blob.digest)
            .expect("path");
        let mut contents = fs::read(&path).expect("blob bytes");
        let last = contents.len() - 1;
        contents[last] ^= 0x01;
        OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .expect("open blob")
            .write_all(&contents)
            .expect("corrupt blob");

        assert!(matches!(
            store.get("workspace-a", BlobPurpose::AggregateState, &blob),
            Err(StoreError::Integrity(_))
        ));
    }

    #[test]
    fn rejects_valid_ciphertext_transplanted_across_workspace_or_purpose() {
        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let bytes = b"same plaintext and BlobRef across scopes";
        let aggregate = store
            .put(
                "workspace-a",
                BlobPurpose::AggregateState,
                bytes,
                MEDIA_TYPE,
            )
            .expect("aggregate blob committed");
        let other_workspace = store
            .put(
                "workspace-b",
                BlobPurpose::AggregateState,
                bytes,
                MEDIA_TYPE,
            )
            .expect("other Workspace blob committed");
        let other_purpose = store
            .put("workspace-a", BlobPurpose::Artifact, bytes, MEDIA_TYPE)
            .expect("other purpose blob committed");
        assert_eq!(aggregate, other_workspace);
        assert_eq!(aggregate, other_purpose);

        let aggregate_path = store
            .object_path(
                "workspace-a",
                BlobPurpose::AggregateState,
                &aggregate.digest,
            )
            .expect("aggregate object path");
        let aggregate_envelope = fs::read(aggregate_path).expect("aggregate envelope");

        let other_workspace_path = store
            .object_path(
                "workspace-b",
                BlobPurpose::AggregateState,
                &other_workspace.digest,
            )
            .expect("other Workspace object path");
        fs::write(&other_workspace_path, &aggregate_envelope)
            .expect("transplant envelope to another Workspace");
        assert!(matches!(
            store.get(
                "workspace-b",
                BlobPurpose::AggregateState,
                &other_workspace
            ),
            Err(StoreError::Integrity(message)) if message == "blob authentication failed"
        ));

        let other_purpose_path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &other_purpose.digest)
            .expect("other purpose object path");
        fs::write(&other_purpose_path, &aggregate_envelope)
            .expect("transplant envelope to another purpose");
        assert!(matches!(
            store.get("workspace-a", BlobPurpose::Artifact, &other_purpose),
            Err(StoreError::Integrity(message)) if message == "blob authentication failed"
        ));
    }

    #[test]
    fn remove_is_idempotent_for_missing_blob_objects() {
        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"remove me",
                MEDIA_TYPE,
            )
            .expect("blob committed");
        let path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
            .expect("object path");

        store
            .remove("workspace-a", BlobPurpose::Artifact, &blob)
            .expect("first deletion succeeds");
        assert!(!path.exists(), "the exact object was removed");
        store
            .remove("workspace-a", BlobPurpose::Artifact, &blob)
            .expect("deleting an absent object is idempotent");
        store
            .remove("workspace-a", BlobPurpose::Artifact, &blob)
            .expect("repeated deletion remains idempotent");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_remove_unsafe_blob_objects() {
        use std::os::unix::fs::symlink;

        let directory = private_tempdir();
        let sentinel = tempfile::NamedTempFile::new().expect("outside sentinel");
        fs::write(sentinel.path(), b"must remain untouched").expect("sentinel contents");
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"replace me",
                MEDIA_TYPE,
            )
            .expect("blob committed");
        let path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
            .expect("object path");

        fs::remove_file(&path).expect("remove original object for adversarial setup");
        symlink(sentinel.path(), &path).expect("replace object with symlink");
        assert!(matches!(
            store.remove("workspace-a", BlobPurpose::Artifact, &blob),
            Err(StoreError::Integrity(_))
        ));
        assert!(
            fs::symlink_metadata(&path)
                .expect("unsafe object remains for diagnosis")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(sentinel.path()).expect("sentinel remains readable"),
            b"must remain untouched"
        );

        fs::remove_file(&path).expect("remove symlink before second case");
        fs::create_dir(&path).expect("replace object with directory");
        assert!(matches!(
            store.remove("workspace-a", BlobPurpose::Artifact, &blob),
            Err(StoreError::Integrity(_))
        ));
        assert!(path.is_dir(), "unsafe directory remains untouched");
    }

    #[cfg(unix)]
    #[test]
    fn fifo_blob_objects_are_rejected_without_blocking() {
        const CHILD_MARKER: &str = "LITECOWORK_FIFO_TEST_CHILD";
        if std::env::var_os(CHILD_MARKER).is_none() {
            let mut child = std::process::Command::new(
                std::env::current_exe().expect("current test executable"),
            )
            .args([
                "--exact",
                "blob::tests::fifo_blob_objects_are_rejected_without_blocking",
                "--nocapture",
            ])
            .env(CHILD_MARKER, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn bounded FIFO test child");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match child.try_wait().expect("poll FIFO test child") {
                    Some(status) => {
                        assert!(status.success(), "FIFO child exited with {status}");
                        return;
                    }
                    None if Instant::now() >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("FIFO operations exceeded the five-second test deadline");
                    }
                    None => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        }

        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"fifo target",
                MEDIA_TYPE,
            )
            .expect("blob committed");
        let path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
            .expect("object path");
        fs::remove_file(&path).expect("remove object before FIFO fixture");
        let parent_path = path.parent().expect("object parent");
        let parent = File::open(parent_path).expect("open private object parent");
        let name = path.file_name().expect("object filename");
        rustix::fs::mkfifoat(&parent, name, rustix::fs::Mode::from_raw_mode(0o600))
            .expect("create FIFO at object name");

        assert!(matches!(
            FileBlobStore::new(directory.path(), FixedKeys).get(
                "workspace-a",
                BlobPurpose::Artifact,
                &blob
            ),
            Err(StoreError::Integrity(_))
        ));
        assert!(matches!(
            FileBlobStore::new(directory.path(), FixedKeys).remove(
                "workspace-a",
                BlobPurpose::Artifact,
                &blob
            ),
            Err(StoreError::Integrity(_))
        ));
        assert!(path.exists(), "unsafe FIFO remains for diagnosis");
    }

    #[cfg(unix)]
    #[test]
    fn configured_root_sync_failure_is_retried_before_namespace_creation() {
        let directory = private_tempdir();
        let root_parent = directory.path().parent().expect("temporary root parent");
        let store = FileBlobStore::with_test_directory_sync(
            directory.path(),
            FixedKeys,
            fail_nth_sync_for_directory(root_parent, 0),
        );

        assert!(matches!(
            store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"retry configured root sync",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        let retried = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"retry configured root sync",
                MEDIA_TYPE,
            )
            .expect("configured root parent sync is retried");
        assert_eq!(
            store
                .get("workspace-a", BlobPurpose::Artifact, &retried)
                .expect("retried blob is readable"),
            b"retry configured root sync"
        );
    }

    #[cfg(unix)]
    #[test]
    fn namespace_sync_failure_is_retried_per_workspace() {
        let directory = private_tempdir();
        let setup = FileBlobStore::new(directory.path(), FixedKeys);
        let initial = setup
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"initial content",
                MEDIA_TYPE,
            )
            .expect("create Workspace A namespace");
        let purpose_path = setup
            .object_path("workspace-a", BlobPurpose::Artifact, &initial.digest)
            .expect("purpose path");
        let workspace_path = purpose_path
            .parent()
            .and_then(Path::parent)
            .expect("Workspace path");
        let store = FileBlobStore::with_test_directory_sync(
            directory.path(),
            FixedKeys,
            fail_nth_sync_for_directory(workspace_path, 0),
        );

        assert!(matches!(
            store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"retry Workspace A",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        store
            .put(
                "workspace-b",
                BlobPurpose::Artifact,
                b"Workspace B succeeds",
                MEDIA_TYPE,
            )
            .expect("Workspace B sync succeeds independently");
        let retried = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"retry Workspace A",
                MEDIA_TYPE,
            )
            .expect("Workspace A retries its failed namespace sync");
        assert_eq!(
            store
                .get("workspace-a", BlobPurpose::Artifact, &retried)
                .expect("retried blob is available"),
            b"retry Workspace A"
        );
    }

    #[cfg(unix)]
    #[test]
    fn published_blob_sync_failure_is_retried_before_idempotent_success() {
        let directory = private_tempdir();
        let setup = FileBlobStore::new(directory.path(), FixedKeys);
        let existing = setup
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"existing content",
                MEDIA_TYPE,
            )
            .expect("create Workspace namespace");
        let purpose_path = setup
            .object_path("workspace-a", BlobPurpose::Artifact, &existing.digest)
            .expect("purpose path");
        let purpose_path = purpose_path.parent().expect("purpose directory");
        let store = FileBlobStore::with_test_directory_sync(
            directory.path(),
            FixedKeys,
            fail_nth_sync_for_directory(purpose_path, 1),
        );

        assert!(matches!(
            store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"published before sync failure",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        let retried = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"published before sync failure",
                MEDIA_TYPE,
            )
            .expect("idempotent retry re-syncs the published namespace");
        assert_eq!(
            store
                .get("workspace-a", BlobPurpose::Artifact, &retried)
                .expect("published object is readable"),
            b"published before sync failure"
        );
    }

    #[cfg(unix)]
    #[test]
    fn competing_publish_sync_failure_is_retried_before_idempotent_success() {
        let directory = private_tempdir();
        let setup = FileBlobStore::new(directory.path(), FixedKeys);
        let initial = setup
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"initial content",
                MEDIA_TYPE,
            )
            .expect("create Workspace namespace");
        let purpose_path = setup
            .object_path("workspace-a", BlobPurpose::Artifact, &initial.digest)
            .expect("purpose path");
        let purpose_path = purpose_path.parent().expect("purpose directory");
        let mut store = FileBlobStore::with_test_directory_sync(
            directory.path(),
            FixedKeys,
            fail_nth_sync_for_directory(purpose_path, 1),
        );
        let competing_root = directory.path().to_path_buf();
        let competing_bytes = b"competing publish".to_vec();
        store.test_before_blob_operation = Some(Arc::new(move || {
            FileBlobStore::new(&competing_root, FixedKeys)
                .put(
                    "workspace-a",
                    BlobPurpose::Artifact,
                    &competing_bytes,
                    MEDIA_TYPE,
                )
                .expect("competing writer publishes the same content first");
        }));

        assert!(matches!(
            store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"competing publish",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        let retried = store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"competing publish",
                MEDIA_TYPE,
            )
            .expect("EEXIST retry syncs the competing entry before success");
        assert_eq!(
            store
                .get("workspace-a", BlobPurpose::Artifact, &retried)
                .expect("competing object is readable"),
            b"competing publish"
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_blob_delete_retry_resyncs_after_unlink_sync_failure() {
        let directory = private_tempdir();
        let setup = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = setup
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"delete after sync failure",
                MEDIA_TYPE,
            )
            .expect("create blob");
        let purpose_path = setup
            .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
            .expect("purpose path");
        let purpose_path = purpose_path.parent().expect("purpose directory");
        let store = FileBlobStore::with_test_directory_sync(
            directory.path(),
            FixedKeys,
            fail_nth_sync_for_directory(purpose_path, 1),
        );

        assert!(matches!(
            store.remove("workspace-a", BlobPurpose::Artifact, &blob),
            Err(StoreError::Io(_))
        ));
        store
            .remove("workspace-a", BlobPurpose::Artifact, &blob)
            .expect("missing-object retry syncs the completed unlink");
        assert!(
            !setup
                .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
                .expect("blob path")
                .exists()
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_blob_directory_ancestors() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let temporary = tempfile::tempdir().expect("temporary blob test root");
        let external_root = tempfile::tempdir().expect("external target directory");
        fs::set_permissions(external_root.path(), fs::Permissions::from_mode(0o700))
            .expect("restrict external target directory");
        let linked_root = temporary.path().join("linked-root");
        symlink(external_root.path(), &linked_root).expect("link configured blob root");
        let linked_root_store = FileBlobStore::new(&linked_root, FixedKeys);

        assert!(matches!(
            linked_root_store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"must stay in configured root",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        assert_eq!(
            fs::read_dir(external_root.path())
                .expect("external root remains readable")
                .count(),
            0,
            "a symlinked configured root must not receive blob directories"
        );

        let configured_root = temporary.path().join("blob-root");
        fs::create_dir(&configured_root).expect("create real configured root");
        fs::set_permissions(&configured_root, fs::Permissions::from_mode(0o700))
            .expect("restrict real configured root");
        let workspace_directory = hex::encode(Sha256::digest(b"workspace-a"));
        let linked_workspace = configured_root.join(workspace_directory);
        symlink(external_root.path(), &linked_workspace).expect("link Workspace directory");
        let workspace_link_store = FileBlobStore::new(&configured_root, FixedKeys);

        assert!(matches!(
            workspace_link_store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"must stay in workspace scope",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        assert_eq!(
            fs::read_dir(external_root.path())
                .expect("external target remains readable")
                .count(),
            0,
            "a symlinked Workspace directory must not receive purpose/object files"
        );

        let external_store = FileBlobStore::new(external_root.path(), FixedKeys);
        let outside_blob = external_store
            .put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"preserve external object",
                MEDIA_TYPE,
            )
            .expect("create an object outside the configured root");
        let outside_path = external_store
            .object_path("workspace-a", BlobPurpose::Artifact, &outside_blob.digest)
            .expect("external object path");
        assert!(matches!(
            workspace_link_store.get("workspace-a", BlobPurpose::Artifact, &outside_blob),
            Err(StoreError::Io(_))
        ));
        assert!(matches!(
            workspace_link_store.remove("workspace-a", BlobPurpose::Artifact, &outside_blob),
            Err(StoreError::Io(_))
        ));
        assert_eq!(
            external_store
                .get("workspace-a", BlobPurpose::Artifact, &outside_blob)
                .expect("external object remains readable"),
            b"preserve external object"
        );
        assert!(outside_path.is_file(), "external object remains present");

        let purpose_link_root = temporary.path().join("purpose-link-root");
        fs::create_dir(&purpose_link_root).expect("create purpose-link root");
        fs::set_permissions(&purpose_link_root, fs::Permissions::from_mode(0o700))
            .expect("restrict purpose-link root");
        let purpose_workspace = purpose_link_root.join(hex::encode(Sha256::digest(b"workspace-a")));
        fs::create_dir(&purpose_workspace).expect("create real Workspace directory");
        fs::set_permissions(&purpose_workspace, fs::Permissions::from_mode(0o700))
            .expect("restrict Workspace directory");
        let purpose_path = purpose_workspace.join("artifact");
        symlink(external_root.path(), &purpose_path).expect("link purpose directory");
        let purpose_link_store = FileBlobStore::new(&purpose_link_root, FixedKeys);
        let purpose_object = purpose_link_store
            .object_path("workspace-a", BlobPurpose::Artifact, &outside_blob.digest)
            .expect("purpose-scoped object path");
        let purpose_object_name = purpose_object.file_name().expect("object filename");
        let external_bytes = fs::read(&outside_path).expect("read external ciphertext");
        let purpose_external_object = external_root.path().join(purpose_object_name);
        fs::write(&purpose_external_object, &external_bytes)
            .expect("place sentinel at redirected object path");

        assert!(matches!(
            purpose_link_store.put(
                "workspace-a",
                BlobPurpose::Artifact,
                b"must stay in purpose scope",
                MEDIA_TYPE,
            ),
            Err(StoreError::Io(_))
        ));
        assert!(matches!(
            purpose_link_store.get("workspace-a", BlobPurpose::Artifact, &outside_blob),
            Err(StoreError::Io(_))
        ));
        assert!(matches!(
            purpose_link_store.remove("workspace-a", BlobPurpose::Artifact, &outside_blob),
            Err(StoreError::Io(_))
        ));
        assert_eq!(
            fs::read(&purpose_external_object).expect("redirected sentinel remains"),
            external_bytes
        );
    }

    #[cfg(unix)]
    #[test]
    fn get_does_not_follow_workspace_replacement_after_scope_validation() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = private_tempdir();
        let external = private_tempdir();
        let workspace_id = "workspace-a";
        let purpose = BlobPurpose::Artifact;
        let original_store = FileBlobStore::new(root.path(), FixedKeys);
        original_store
            .put(workspace_id, purpose, b"original scope", MEDIA_TYPE)
            .expect("create original scope");
        let external_store = FileBlobStore::new(external.path(), FixedKeys);
        let external_blob = external_store
            .put(workspace_id, purpose, b"outside scope secret", MEDIA_TYPE)
            .expect("create external sentinel");

        let workspace_name = hex::encode(Sha256::digest(workspace_id.as_bytes()));
        let workspace_directory = root.path().join(&workspace_name);
        let displaced_workspace = root.path().join("displaced-workspace");
        let external_workspace = external.path().join(&workspace_name);
        let root_path = root.path().to_path_buf();
        let displaced_for_hook = displaced_workspace.clone();
        let race_store =
            FileBlobStore::with_test_before_blob_operation(root.path(), FixedKeys, move || {
                fs::rename(&workspace_directory, &displaced_for_hook)
                    .expect("displace validated Workspace directory");
                symlink(&external_workspace, &workspace_directory)
                    .expect("replace Workspace directory with external symlink");
            });

        assert!(matches!(
            race_store.get(workspace_id, purpose, &external_blob),
            Err(StoreError::NotFound)
        ));
        assert_eq!(
            external_store
                .get(workspace_id, purpose, &external_blob)
                .expect("external sentinel remains readable"),
            b"outside scope secret"
        );
        assert!(
            fs::symlink_metadata(root_path.join(workspace_name))
                .expect("replacement remains for diagnosis")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::metadata(displaced_workspace)
                .expect("original opened scope remains present")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[cfg(unix)]
    #[test]
    fn put_does_not_write_through_workspace_replacement_after_scope_open() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = private_tempdir();
        let external = private_tempdir();
        let workspace_id = "workspace-a";
        let purpose = BlobPurpose::Artifact;
        FileBlobStore::new(root.path(), FixedKeys)
            .put(workspace_id, purpose, b"original scope", MEDIA_TYPE)
            .expect("create original scope");
        FileBlobStore::new(external.path(), FixedKeys)
            .put(workspace_id, purpose, b"external sentinel", MEDIA_TYPE)
            .expect("create external scope");

        let workspace_name = hex::encode(Sha256::digest(workspace_id.as_bytes()));
        let workspace_directory = root.path().join(&workspace_name);
        let displaced_workspace = root.path().join("displaced-workspace");
        let displaced_for_hook = displaced_workspace.clone();
        let external_workspace = external.path().join(&workspace_name);
        let race_store =
            FileBlobStore::with_test_before_blob_operation(root.path(), FixedKeys, move || {
                fs::rename(&workspace_directory, &displaced_for_hook)
                    .expect("displace opened Workspace directory");
                symlink(&external_workspace, &workspace_directory)
                    .expect("replace Workspace directory with external symlink");
            });
        let blob = race_store
            .put(workspace_id, purpose, b"new private blob", MEDIA_TYPE)
            .expect("write through the opened Workspace directory");

        assert!(matches!(
            FileBlobStore::new(external.path(), FixedKeys).get(workspace_id, purpose, &blob),
            Err(StoreError::NotFound)
        ));
        let object_path = displaced_workspace
            .join(purpose.as_str().to_ascii_lowercase())
            .join(format!(
                "{}.blob",
                hex::encode(parse_digest(&blob.digest).unwrap())
            ));
        assert!(object_path.is_file(), "new blob stays in the opened scope");
        assert_eq!(
            fs::metadata(displaced_workspace)
                .expect("opened Workspace directory remains present")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[cfg(unix)]
    #[test]
    fn remove_does_not_follow_workspace_replacement_after_scope_open() {
        use std::os::unix::fs::symlink;

        let root = private_tempdir();
        let external = private_tempdir();
        let workspace_id = "workspace-a";
        let purpose = BlobPurpose::Artifact;
        let target = FileBlobStore::new(root.path(), FixedKeys)
            .put(workspace_id, purpose, b"same scoped object", MEDIA_TYPE)
            .expect("create object in original scope");
        let external_store = FileBlobStore::new(external.path(), FixedKeys);
        external_store
            .put(workspace_id, purpose, b"external scope entry", MEDIA_TYPE)
            .expect("create external scope");
        let external_object = external_store
            .put(workspace_id, purpose, b"same scoped object", MEDIA_TYPE)
            .expect("create external object with same content address");
        assert_eq!(target.digest, external_object.digest);

        let workspace_name = hex::encode(Sha256::digest(workspace_id.as_bytes()));
        let workspace_directory = root.path().join(&workspace_name);
        let displaced_workspace = root.path().join("displaced-workspace");
        let displaced_for_hook = displaced_workspace.clone();
        let external_workspace = external.path().join(&workspace_name);
        let race_store =
            FileBlobStore::with_test_before_blob_operation(root.path(), FixedKeys, move || {
                fs::rename(&workspace_directory, &displaced_for_hook)
                    .expect("displace opened Workspace directory");
                symlink(&external_workspace, &workspace_directory)
                    .expect("replace Workspace directory with external symlink");
            });

        race_store
            .remove(workspace_id, purpose, &target)
            .expect("remove through the opened Workspace directory");
        assert_eq!(
            external_store
                .get(workspace_id, purpose, &external_object)
                .expect("external object remains present and readable"),
            b"same scoped object"
        );
        let displaced_object = displaced_workspace
            .join(purpose.as_str().to_ascii_lowercase())
            .join(format!(
                "{}.blob",
                hex::encode(parse_digest(&target.digest).unwrap())
            ));
        assert!(
            !displaced_object.exists(),
            "the object is removed from the opened Workspace directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_preexisting_blob_directory_with_broad_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &digest(b"private"))
            .expect("object path");
        let parent = path.parent().expect("object parent");
        fs::create_dir_all(parent).expect("create broad directory");
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755))
            .expect("set broad directory permissions");

        assert!(matches!(
            store.put("workspace-a", BlobPurpose::Artifact, b"private", MEDIA_TYPE,),
            Err(StoreError::Io(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_read_blob_from_directory_with_broad_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = private_tempdir();
        let store = FileBlobStore::new(directory.path(), FixedKeys);
        let blob = store
            .put("workspace-a", BlobPurpose::Artifact, b"private", MEDIA_TYPE)
            .expect("blob committed");
        let path = store
            .object_path("workspace-a", BlobPurpose::Artifact, &blob.digest)
            .expect("object path");
        fs::set_permissions(
            path.parent().expect("object parent"),
            fs::Permissions::from_mode(0o755),
        )
        .expect("broaden object directory permissions");

        assert!(matches!(
            store.get("workspace-a", BlobPurpose::Artifact, &blob),
            Err(StoreError::Io(_))
        ));
    }
}
