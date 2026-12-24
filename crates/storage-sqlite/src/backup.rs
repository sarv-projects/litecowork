//! E13-S01 — local desktop backup, verification, restore, and safe-upgrade checks.
//!
//! The implementation is deliberately conservative:
//!
//! * a backup is a single encrypted container file. The manifest, the filtered
//!   database snapshot and every referenced blob envelope are authenticated
//!   chunks inside that container;
//! * the container key is derived from an operator supplied passphrase with
//!   PBKDF2-HMAC-SHA256. The passphrase is never written to the container, to
//!   the archive name, or to a log line;
//! * the snapshot is a Workspace-filtered serialization. Runtime-local
//!   provider handles, local recovery registries and live authority (leases,
//!   locks, secret leases) are never carried;
//! * blob envelopes are copied verbatim. The backup records the `BlobRef`
//!   metadata each envelope's associated data is bound to, so a restore can
//!   prove that every blob still decrypts before it replaces anything;
//! * restore is all-or-nothing. Everything is verified and staged first; the
//!   destination is only replaced after every check has passed.

use crate::blob::WorkspaceBlobKeyProvider;
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use fs2::FileExt;
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use storage_core::{
    BACKUP_BLOB_ROOT, BACKUP_CONTAINER_MAGIC, BACKUP_CONTAINER_VERSION,
    BACKUP_CONTENT_ALGORITHM_XCHACHA20POLY1305, BACKUP_DATABASE_SNAPSHOT_PATH,
    BACKUP_EXCLUDED_BLOB_PURPOSES, BACKUP_EXCLUDED_TABLES, BACKUP_INSTALLATION_TABLES,
    BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS, BACKUP_KDF_MAXIMUM_ITERATIONS,
    BACKUP_KDF_MINIMUM_ITERATIONS, BACKUP_KDF_PBKDF2_HMAC_SHA256, BACKUP_MAX_BLOB_DESCRIPTORS,
    BACKUP_MAX_CHUNK_BYTES, BACKUP_MAX_MANIFEST_BYTES, BACKUP_MAX_PAYLOAD_CHUNKS,
    BACKUP_WORKSPACE_SCOPED_TABLES, BackupArchiveManifest, BackupBlobDescriptor,
    BackupCreateOutcome, BackupEventCursor, BackupKeyReference, BackupPayloadDescriptor,
    BackupRestoreOutcome, BackupVerification, BackupWorkspaceFilter, BackupWorkspaceTable,
    BlobPurpose, SchemaCompatibility, StoreError, backup_integrity_payload,
    check_schema_compatibility,
};
use zeroize::Zeroizing;

/// The oldest schema version this Runtime can open.
///
/// The migration chain in `storage-sqlite` can take a v1 database forward, so
/// v1 is the oldest baseline a safe upgrade may be asked to perform.
pub const MINIMUM_SUPPORTED_SCHEMA_VERSION: i64 = 1;

/// Payload chunk size inside the container (1 MiB).
const CHUNK_SIZE: usize = 1024 * 1024;

/// Fixed container header size in bytes.
const HEADER_LEN: usize = 66;

/// Blob envelope magic bytes (`LCB1`).
const BLOB_ENVELOPE_MAGIC: &[u8; 4] = b"LCB1";

/// Blob envelope header size: magic, key version and nonce.
const BLOB_HEADER_LEN: usize = 32;

/// Nonce length used by XChaCha20-Poly1305.
const NONCE_LEN: usize = 24;

/// Authentication tag length appended by XChaCha20-Poly1305.
const TAG_LEN: usize = 16;

/// File name of the local SQLite database inside the state directory.
pub const DATABASE_FILE_NAME: &str = "litecowork.sqlite3";

/// Directory name of the local blob store inside the state directory.
pub const BLOB_DIRECTORY_NAME: &str = "blobs";

/// An operator supplied container passphrase.
///
/// The passphrase is never serialized, logged, or written to the archive. It is
/// zeroized when dropped.
#[derive(Clone)]
pub struct BackupPassphrase(Zeroizing<String>);

impl BackupPassphrase {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for BackupPassphrase {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("BackupPassphrase(<redacted>)")
    }
}

/// Request to create a backup container.
pub struct BackupCreateRequest {
    pub backup_id: String,
    pub workspace_id: String,
    pub passphrase: BackupPassphrase,
    pub kdf_iterations: u32,
    pub now: String,
}

/// A local backup/restore service bound to one installation state directory.
#[derive(Clone, Debug)]
pub struct LocalBackupService {
    state_directory: PathBuf,
    database_path: PathBuf,
    blob_root: PathBuf,
}

impl LocalBackupService {
    /// Binds the service to an installation state directory.
    pub fn new(state_directory: impl Into<PathBuf>) -> Self {
        let state_directory = state_directory.into();
        Self {
            database_path: state_directory.join(DATABASE_FILE_NAME),
            blob_root: state_directory.join(BLOB_DIRECTORY_NAME),
            state_directory,
        }
    }

    pub fn state_directory(&self) -> &Path {
        &self.state_directory
    }

    pub fn database_path(&self) -> &Path {
        &self.database_path
    }

    pub fn blob_root(&self) -> &Path {
        &self.blob_root
    }

    /// Reads the live schema version of the installation.
    pub fn current_schema_version(&self) -> Result<i64, StoreError> {
        let connection = open_database(&self.database_path)?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(map_database_error)?;
        Ok(version)
    }

    /// Reports whether the installation may be upgraded by this Runtime.
    ///
    /// A safe upgrade refuses to run on an unknown schema version. A database
    /// written by a newer Runtime is refused, and a database older than the
    /// oldest supported baseline is refused as well.
    pub fn check_upgrade_compatibility(&self) -> Result<SchemaCompatibility, StoreError> {
        let found = self.current_schema_version()?;
        Ok(check_schema_compatibility(
            found,
            MINIMUM_SUPPORTED_SCHEMA_VERSION,
            crate::SCHEMA_VERSION,
        ))
    }

    /// Creates, verifies and registers a backup container.
    pub fn create_backup(
        &self,
        keys: &dyn WorkspaceBlobKeyProvider,
        request: &BackupCreateRequest,
    ) -> Result<BackupCreateOutcome, StoreError> {
        validate_backup_id(&request.backup_id)?;
        if request.workspace_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "workspace ID is required for a backup".to_owned(),
            ));
        }
        if !kdf_iterations_are_supported(request.kdf_iterations) {
            return Err(StoreError::Invalid(format!(
                "backup key derivation requires between {BACKUP_KDF_MINIMUM_ITERATIONS} and {BACKUP_KDF_MAXIMUM_ITERATIONS} iterations"
            )));
        }
        if !self.database_path.exists() {
            return Err(StoreError::NotFound);
        }

        let archive_path = self
            .state_directory
            .join("backups")
            .join(format!("{}.lcbbackup", request.backup_id));
        if archive_path.exists() {
            return Err(StoreError::Invalid(
                "a backup with this identifier already exists".to_owned(),
            ));
        }
        ensure_private_directory(
            archive_path
                .parent()
                .expect("the archive path always has a parent"),
        )?;

        let staging = self
            .state_directory
            .join(format!(".backup-staging-{}", request.backup_id));
        remove_directory_if_present(&staging)?;
        ensure_private_directory(&staging)?;

        let result = self.create_backup_inner(keys, request, &archive_path, &staging);
        // The staging area holds a plaintext snapshot. It is removed on every
        // exit path so excluded rows never linger next to the installation.
        let _ = remove_directory_if_present(&staging);
        result
    }

    fn create_backup_inner(
        &self,
        keys: &dyn WorkspaceBlobKeyProvider,
        request: &BackupCreateRequest,
        archive_path: &Path,
        staging: &Path,
    ) -> Result<BackupCreateOutcome, StoreError> {
        let snapshot_path = staging.join(DATABASE_FILE_NAME);
        let snapshot =
            build_filtered_snapshot(&self.database_path, &snapshot_path, &request.workspace_id)?;
        let blobs = collect_backup_blobs(
            keys,
            &request.workspace_id,
            &self.blob_root,
            staging,
            &snapshot.blob_ref_candidates,
        )?;

        let database_descriptor = BackupPayloadDescriptor {
            relative_path: BACKUP_DATABASE_SNAPSHOT_PATH.to_owned(),
            size_bytes: file_size(&snapshot_path)?,
            digest: file_digest(&snapshot_path)?,
        };

        let event_cursors = read_event_cursors(&self.database_path, &request.workspace_id)?;
        let excluded_tables: Vec<String> = BACKUP_EXCLUDED_TABLES
            .iter()
            .map(|table| (*table).to_owned())
            .collect();
        let key_references = derive_key_references(&request.workspace_id, &blobs);

        let integrity_payload = backup_integrity_payload(
            snapshot.schema_version,
            &database_descriptor,
            &blobs,
            &key_references,
            &event_cursors,
        );
        let integrity_digest = digest_bytes(&canonical_json(&integrity_payload)?);

        let mut manifest = BackupArchiveManifest {
            format_version: u32::from(BACKUP_CONTAINER_VERSION),
            backup_id: request.backup_id.clone(),
            workspace_id: request.workspace_id.clone(),
            created_at: request.now.clone(),
            verified_at: request.now.clone(),
            schema_version: snapshot.schema_version,
            source_runtime_id: snapshot.source_runtime_id.clone(),
            event_cursors,
            database_snapshot: database_descriptor,
            blobs,
            key_references,
            excluded_tables,
            integrity_digest: integrity_digest.clone(),
            manifest_authentication: String::new(),
            dropped_local_row_counts: snapshot.dropped_local_row_counts.clone(),
        };
        manifest.manifest_authentication = manifest_authentication(&manifest)?;

        let manifest_bytes = canonical_json(&manifest)?;
        let archive_size = write_container(
            archive_path,
            request.passphrase.expose(),
            request.kdf_iterations,
            &manifest_bytes,
            &staged_files(staging, &manifest)?,
        )?;

        // The archive is only advertised as restorable after it has been read
        // back and every digest re-verified.
        let verification = self.verify_backup(archive_path, &request.passphrase)?;
        if verification.backup_id != manifest.backup_id
            || verification.integrity_digest != manifest.integrity_digest
        {
            return Err(StoreError::Integrity(
                "the written backup did not verify against its own manifest".to_owned(),
            ));
        }

        let manifest_row_recorded =
            record_manifest_row(&self.database_path, &manifest, &request.now).is_ok();

        Ok(BackupCreateOutcome {
            backup_id: manifest.backup_id.clone(),
            workspace_id: manifest.workspace_id.clone(),
            schema_version: manifest.schema_version,
            archive_path: archive_path.display().to_string(),
            archive_size_bytes: archive_size,
            blob_count: manifest.blobs.len(),
            database_digest: manifest.database_snapshot.digest.clone(),
            integrity_digest,
            created_at: manifest.created_at.clone(),
            manifest_row_recorded,
        })
    }

    /// Verifies a backup container without mutating anything.
    pub fn verify_backup(
        &self,
        archive_path: &Path,
        passphrase: &BackupPassphrase,
    ) -> Result<BackupVerification, StoreError> {
        verify_container(archive_path, passphrase.expose())
    }

    /// Restores a backup into a fresh installation state directory.
    ///
    /// The restore is all-or-nothing: the container is fully verified, the
    /// payload is staged, the staged database is re-verified, live authority is
    /// revoked and only then is the destination replaced.
    pub fn restore_backup(
        &self,
        archive_path: &Path,
        passphrase: &BackupPassphrase,
        destination: &Path,
        keys: &dyn WorkspaceBlobKeyProvider,
        runtime_lock: Option<&Path>,
    ) -> Result<BackupRestoreOutcome, StoreError> {
        if let Some(lock) = runtime_lock {
            ensure_runtime_is_not_running(lock)?;
        }
        ensure_destination_is_available(destination)?;

        let manifest = read_container_manifest(archive_path, passphrase.expose())?;

        let staging = destination.with_extension(format!(
            "restore-staging-{}",
            sanitize_path_segment(&manifest.backup_id)
        ));
        remove_directory_if_present(&staging)?;
        ensure_private_directory(&staging)?;

        let outcome = self
            .restore_into_staging(archive_path, passphrase, &staging, &manifest, keys)
            .inspect_err(|_| {
                let _ = remove_directory_if_present(&staging);
            })?;

        // The destination must still be free at the moment of the swap.
        ensure_destination_is_available(destination)?;
        if destination.exists() {
            fs::remove_dir(destination).map_err(|error| {
                StoreError::Io(format!("could not clear the restore destination: {error}"))
            })?;
        }
        fs::rename(&staging, destination).map_err(|error| {
            StoreError::Io(format!(
                "could not install the restored state directory: {error}"
            ))
        })?;

        Ok(outcome)
    }

    fn restore_into_staging(
        &self,
        archive_path: &Path,
        passphrase: &BackupPassphrase,
        staging: &Path,
        manifest: &BackupArchiveManifest,
        keys: &dyn WorkspaceBlobKeyProvider,
    ) -> Result<BackupRestoreOutcome, StoreError> {
        extract_container(archive_path, passphrase.expose(), staging, manifest)?;

        let snapshot_path = staging.join(DATABASE_FILE_NAME);
        verify_restored_snapshot(&snapshot_path, manifest)?;

        let revoked_grant_count = revoke_live_authority(&snapshot_path)? as usize;
        let dropped_lease_count: usize = [
            "execution_leases",
            "environment_control_leases",
            "secret_leases",
        ]
        .iter()
        .map(|table| {
            manifest
                .dropped_local_row_counts
                .get(*table)
                .copied()
                .unwrap_or(0) as usize
        })
        .sum();

        // Every restored blob must decrypt with the referenced key version
        // before the destination is replaced.
        verify_restored_blobs(keys, staging, manifest)?;

        let restored_at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| manifest.verified_at.clone());

        Ok(BackupRestoreOutcome {
            backup_id: manifest.backup_id.clone(),
            workspace_id: manifest.workspace_id.clone(),
            schema_version: manifest.schema_version,
            restored_blob_count: manifest.blobs.len(),
            revoked_grant_count,
            dropped_lease_count,
            restored_at,
            new_runtime_identity_required: true,
        })
    }
}

// ---------------------------------------------------------------------------
// Snapshot construction
// ---------------------------------------------------------------------------

/// Summary of the filtered snapshot that was produced.
struct SnapshotSummary {
    schema_version: i64,
    source_runtime_id: Option<String>,
    dropped_local_row_counts: BTreeMap<String, u64>,
    blob_ref_candidates: Vec<BlobRefCandidate>,
}

/// Produces a Workspace-filtered snapshot of the local database.
///
/// The snapshot keeps the exact schema of the source (so the restored database
/// opens against the current migration ledger without rewriting it) and drops
/// the rows of every Runtime-local or live-authority table.
fn build_filtered_snapshot(
    source_path: &Path,
    destination_path: &Path,
    workspace_id: &str,
) -> Result<SnapshotSummary, StoreError> {
    let source = open_database(source_path)?;
    validate_backup_table_map(&source)?;
    let workspace_exists: i64 = source
        .query_row(
            "SELECT COUNT(*) FROM workspaces WHERE workspace_id = ?1",
            params![workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if workspace_exists != 1 {
        return Err(StoreError::Invalid(
            "the requested Workspace does not exist in this installation".to_owned(),
        ));
    }
    if destination_path.exists() {
        fs::remove_file(destination_path).map_err(|error| {
            StoreError::Io(format!("could not clear the snapshot destination: {error}"))
        })?;
    }

    // `VACUUM INTO` produces a transactionally consistent copy of the live
    // database without blocking the writer for the whole copy.
    source
        .execute(
            "VACUUM INTO ?1",
            params![destination_path.to_string_lossy()],
        )
        .map_err(map_database_error)?;

    let mut snapshot = open_database(destination_path)?;
    validate_backup_table_map(&snapshot)?;
    let snapshot_workspace_count: i64 = snapshot
        .query_row(
            "SELECT COUNT(*) FROM workspaces WHERE workspace_id = ?1",
            params![workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if snapshot_workspace_count != 1 {
        return Err(StoreError::Invalid(
            "the requested Workspace changed while the backup snapshot was being created"
                .to_owned(),
        ));
    }
    let schema_version: i64 = snapshot
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    let source_runtime_id = read_single_runtime_id(&snapshot)?;

    // Delete excluded records and foreign-Workspace rows together. The owner
    // graph includes cyclic and immediate foreign keys, so filtering parent
    // tables one at a time would fail before their children can be removed.
    let transaction = snapshot
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch("PRAGMA defer_foreign_keys = ON")
        .map_err(map_database_error)?;

    // Temporary upload objects and the open session/chunk receipts that name
    // them are Runtime-local execution state. Keep terminal upload history,
    // but never make an unfinished upload appear resumable after restore.
    drop_resumable_upload_state(&transaction)?;

    let mut dropped_local_row_counts = BTreeMap::new();
    let mut content_registry_row_count = None;
    for table in BACKUP_EXCLUDED_TABLES {
        if !table_exists(&transaction, table)? {
            continue;
        }
        if *table == "resource_content_blob_registry" {
            // Keep only the selected Workspace's local registry entries until
            // candidate discovery. This keeps blob refs aligned with the exact
            // VACUUM INTO snapshot without including the registry in the
            // resulting archive.
            content_registry_row_count = Some(count_table_rows(&transaction, table)?);
            let registry_scope = BackupWorkspaceTable {
                table: "resource_content_blob_registry",
                filter: BackupWorkspaceFilter::Column("workspace_id"),
            };
            delete_rows_outside_workspace(&transaction, &registry_scope, workspace_id)?;
            continue;
        }
        let deleted = empty_table(&transaction, table)?;
        if deleted > 0 {
            dropped_local_row_counts.insert((*table).to_owned(), deleted);
        }
    }

    // Excluded operational registries may still reference a Workspace (for
    // example, resource_content_blob_registry), so remove them before deleting
    // the other Workspaces' parent rows.
    for table in BACKUP_WORKSPACE_SCOPED_TABLES {
        delete_rows_outside_workspace(&transaction, table, workspace_id)?;
    }

    let blob_ref_candidates = collect_blob_ref_candidates_from(&transaction, workspace_id)?;

    // The Workspace-scoped registry subset was used only to authenticate blob
    // references. It is Runtime-local and must not be restored.
    if let Some(original_count) = content_registry_row_count {
        empty_table(&transaction, "resource_content_blob_registry")?;
        if original_count > 0 {
            dropped_local_row_counts
                .insert("resource_content_blob_registry".to_owned(), original_count);
        }
    }
    transaction.commit().map_err(map_database_error)?;

    // Reclaim the pages that held the excluded rows so the retained snapshot
    // cannot be mined for them.
    snapshot
        .execute_batch("VACUUM")
        .map_err(map_database_error)?;

    assert_snapshot_is_valid(&snapshot)?;

    Ok(SnapshotSummary {
        schema_version,
        source_runtime_id,
        dropped_local_row_counts,
        blob_ref_candidates,
    })
}

fn drop_resumable_upload_state(connection: &Connection) -> Result<(), StoreError> {
    for (table, predicate) in [
        (
            "resource_upload_chunk_requests",
            "EXISTS (SELECT 1 FROM resource_upload_sessions owner WHERE owner.upload_id = resource_upload_chunk_requests.upload_id AND owner.state IN ('OPEN', 'CONTENT_RECEIVED'))",
        ),
        (
            "resource_upload_chunks",
            "EXISTS (SELECT 1 FROM resource_upload_sessions owner WHERE owner.upload_id = resource_upload_chunks.upload_id AND owner.state IN ('OPEN', 'CONTENT_RECEIVED'))",
        ),
        (
            "resource_upload_sessions",
            "state IN ('OPEN', 'CONTENT_RECEIVED')",
        ),
    ] {
        let triggers = delete_triggers_for_table(connection, table)?;
        let sql = format!(
            "DELETE FROM \"{}\" WHERE {predicate}",
            escape_identifier(table)
        );
        let result = connection.execute(&sql, []);
        let restore_result = restore_delete_triggers(connection, table, triggers);
        result.map_err(map_database_error)?;
        restore_result?;
    }
    Ok(())
}

/// Refuses to create a backup unless every migrated application table has one
/// explicit and valid scope classification. This check is also run against the
/// copied schema so backup behavior cannot depend on an unchecked source DB.
pub(crate) fn validate_backup_table_map(connection: &Connection) -> Result<(), StoreError> {
    let actual_tables = application_tables(connection)?;
    let mut classified = BTreeSet::new();

    for table in BACKUP_WORKSPACE_SCOPED_TABLES {
        if !classified.insert(table.table) {
            return Err(StoreError::CorruptSchema(format!(
                "backup table map classifies {} more than once",
                table.table
            )));
        }
        if !actual_tables.contains(table.table) {
            return Err(StoreError::CorruptSchema(format!(
                "backup table map references missing table {}",
                table.table
            )));
        }

        let expression = workspace_match_expression(table);
        let sql = format!(
            "SELECT 1 FROM \"{}\" WHERE ({expression}) LIMIT 0",
            escape_identifier(table.table)
        );
        let statement = connection.prepare(&sql).map_err(|error| {
            StoreError::CorruptSchema(format!(
                "backup Workspace filter for {} is invalid: {error}",
                table.table
            ))
        })?;
        if statement.parameter_count() != 1 {
            return Err(StoreError::CorruptSchema(format!(
                "backup Workspace filter for {} must use exactly one parameter",
                table.table
            )));
        }
    }

    for table in BACKUP_INSTALLATION_TABLES {
        if !classified.insert(*table) {
            return Err(StoreError::CorruptSchema(format!(
                "backup table map classifies {table} more than once"
            )));
        }
        if !actual_tables.contains(*table) {
            return Err(StoreError::CorruptSchema(format!(
                "backup table map references missing installation table {table}"
            )));
        }
    }

    for table in BACKUP_EXCLUDED_TABLES {
        if !classified.insert(*table) {
            return Err(StoreError::CorruptSchema(format!(
                "backup table map classifies {table} more than once"
            )));
        }
        if !actual_tables.contains(*table) {
            return Err(StoreError::CorruptSchema(format!(
                "backup table map references missing excluded table {table}"
            )));
        }
    }

    let unclassified: Vec<String> = actual_tables
        .iter()
        .filter(|table| !classified.contains(table.as_str()))
        .cloned()
        .collect();
    if !unclassified.is_empty() {
        return Err(StoreError::CorruptSchema(format!(
            "backup table map has unclassified application tables: {}",
            unclassified.join(", ")
        )));
    }

    Ok(())
}

fn application_tables(connection: &Connection) -> Result<BTreeSet<String>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(map_database_error)?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(map_database_error)?;
    let mut tables = BTreeSet::new();
    for name in names {
        tables.insert(name.map_err(map_database_error)?);
    }
    Ok(tables)
}

fn workspace_match_expression(table: &BackupWorkspaceTable) -> String {
    match table.filter {
        BackupWorkspaceFilter::Column(column) => format!(
            "\"{}\".\"{}\" IS ?1",
            escape_identifier(table.table),
            escape_identifier(column)
        ),
        BackupWorkspaceFilter::Predicate(predicate) => predicate.to_owned(),
    }
}

fn delete_rows_outside_workspace(
    connection: &Connection,
    table: &BackupWorkspaceTable,
    workspace_id: &str,
) -> Result<(), StoreError> {
    let triggers = delete_triggers_for_table(connection, table.table)?;
    let expression = workspace_match_expression(table);
    let sql = format!(
        "DELETE FROM \"{}\" WHERE NOT ({expression})",
        escape_identifier(table.table)
    );
    let result = connection.execute(&sql, params![workspace_id]);
    let restore_result = restore_delete_triggers(connection, table.table, triggers);
    result.map_err(map_database_error)?;
    restore_result?;
    Ok(())
}

/// Deletes every row of `table` while preserving the table's delete guards.
///
/// The immutability triggers on the excluded tables abort a plain delete. The
/// snapshot is a throwaway artifact, so the guard is dropped for the delete
/// and re-created from the exact stored SQL afterwards. The resulting schema
/// is byte-identical to the source schema.
fn empty_table(connection: &Connection, table: &str) -> Result<u64, StoreError> {
    let triggers = delete_triggers_for_table(connection, table)?;
    let result = connection.execute(&format!("DELETE FROM \"{}\"", escape_identifier(table)), []);
    let restore_result = restore_delete_triggers(connection, table, triggers);
    let deleted = result.map_err(map_database_error)?;
    restore_result?;
    Ok(deleted as u64)
}

fn restore_delete_triggers(
    connection: &Connection,
    table: &str,
    triggers: Vec<(String, String)>,
) -> Result<(), StoreError> {
    for (name, sql) in triggers {
        connection.execute_batch(&sql).map_err(|error| {
            StoreError::Integrity(format!(
                "could not restore the delete guard {name} on {table}: {error}"
            ))
        })?;
    }
    Ok(())
}

fn delete_triggers_for_table(
    connection: &Connection,
    table: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(params![table], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(map_database_error)?;
    let triggers = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    for (name, _) in &triggers {
        connection
            .execute(&format!("DROP TRIGGER \"{}\"", escape_identifier(name)), [])
            .map_err(map_database_error)?;
    }
    Ok(triggers)
}

fn table_exists(connection: &Connection, table: &str) -> Result<bool, StoreError> {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    Ok(count > 0)
}

fn count_table_rows(connection: &Connection, table: &str) -> Result<u64, StoreError> {
    let sql = format!("SELECT COUNT(*) FROM \"{}\"", escape_identifier(table));
    let count: i64 = connection
        .query_row(&sql, [], |row| row.get(0))
        .map_err(map_database_error)?;
    u64::try_from(count)
        .map_err(|_| StoreError::CorruptSchema(format!("table {table} has a negative row count")))
}

fn assert_snapshot_is_valid(connection: &Connection) -> Result<(), StoreError> {
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(map_database_error)?;
    if integrity != "ok" {
        return Err(StoreError::CorruptSchema(format!(
            "the filtered snapshot failed its integrity check: {integrity}"
        )));
    }
    let violations = foreign_key_violations(connection)?;
    if !violations.is_empty() {
        return Err(StoreError::CorruptSchema(format!(
            "the filtered snapshot references excluded rows: {}",
            violations.join(", ")
        )));
    }
    Ok(())
}

fn foreign_key_violations(connection: &Connection) -> Result<Vec<String>, StoreError> {
    let mut statement = connection
        .prepare("PRAGMA foreign_key_check")
        .map_err(map_database_error)?;
    let rows = statement
        .query_map([], |row| {
            let table: String = row.get(0)?;
            let rowid: Option<i64> = row.get(1)?;
            let parent: String = row.get(2)?;
            Ok(format!("{table}:{rowid:?}->{parent}"))
        })
        .map_err(map_database_error)?;
    let violations = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    Ok(violations)
}

fn read_event_cursors(
    database_path: &Path,
    workspace_id: &str,
) -> Result<Vec<BackupEventCursor>, StoreError> {
    let connection = open_database(database_path)?;
    if !table_exists(&connection, "workspace_origin_sequences")? {
        return Ok(Vec::new());
    }
    let mut statement = connection
        .prepare(
            "SELECT origin_runtime_id, last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 ORDER BY origin_runtime_id",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(params![workspace_id], |row| {
            Ok(BackupEventCursor {
                origin_runtime_id: row.get(0)?,
                last_sequence: row.get(1)?,
            })
        })
        .map_err(map_database_error)?;
    let cursors = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    Ok(cursors)
}

fn read_single_runtime_id(connection: &Connection) -> Result<Option<String>, StoreError> {
    if !table_exists(connection, "runtimes")? {
        return Ok(None);
    }
    let mut statement = connection
        .prepare("SELECT runtime_id FROM runtimes ORDER BY runtime_id LIMIT 1")
        .map_err(map_database_error)?;
    let mut rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(map_database_error)?;
    match rows.next() {
        Some(row) => Ok(Some(row.map_err(map_database_error)?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Blob collection
// ---------------------------------------------------------------------------

/// The `BlobRef` metadata a durable record stores for one blob.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct BlobRefCandidate {
    digest: String,
    size_bytes: u64,
    media_type: String,
}

/// Copies every referenced blob envelope of a Workspace into the staging area
/// and proves that each one can be decrypted with the recorded `BlobRef`.
fn collect_backup_blobs(
    keys: &dyn WorkspaceBlobKeyProvider,
    workspace_id: &str,
    blob_root: &Path,
    staging: &Path,
    candidates: &[BlobRefCandidate],
) -> Result<Vec<BackupBlobDescriptor>, StoreError> {
    let scope_digest = hex_encode(&sha256(workspace_id.as_bytes()));
    let scope_directory = blob_root.join(&scope_digest);
    if !scope_directory.is_dir() {
        return Ok(Vec::new());
    }

    let mut descriptors = Vec::new();
    let mut purposes: Vec<_> = fs::read_dir(&scope_directory)
        .map_err(|error| StoreError::Io(format!("could not read the blob scope: {error}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| StoreError::Io(format!("could not read the blob scope: {error}")))?;
    purposes.sort_by_key(|entry| entry.file_name());

    for purpose_entry in purposes {
        let purpose_name = purpose_entry.file_name().to_string_lossy().to_string();
        let purpose_directory = purpose_entry.path();
        if !purpose_directory.is_dir() {
            continue;
        }
        let purpose = purpose_name.to_ascii_uppercase();
        if BACKUP_EXCLUDED_BLOB_PURPOSES.contains(&purpose.as_str()) {
            continue;
        }
        let mut objects: Vec<_> = fs::read_dir(&purpose_directory)
            .map_err(|error| {
                StoreError::Io(format!(
                    "could not read the blob purpose directory: {error}"
                ))
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                StoreError::Io(format!(
                    "could not read the blob purpose directory: {error}"
                ))
            })?;
        objects.sort_by_key(|entry| entry.file_name());
        for object in objects {
            let object_path = object.path();
            if !object_path.is_file() {
                continue;
            }
            let file_name = object.file_name().to_string_lossy().to_string();
            let Some(digest_hex) = file_name.strip_suffix(".blob") else {
                continue;
            };
            if digest_hex.len() != 64 || !digest_hex.chars().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            let blob_digest = format!("sha256:{digest_hex}");
            let envelope = fs::read(&object_path).map_err(|error| {
                StoreError::Io(format!("could not read a blob envelope: {error}"))
            })?;
            let key_version = read_envelope_key_version(&envelope)?;
            let envelope_digest = digest_bytes(&envelope);
            let relative_path =
                format!("{BACKUP_BLOB_ROOT}/{scope_digest}/{purpose_name}/{file_name}");

            let mut resolved: Option<BlobRefCandidate> = None;
            for candidate in candidates
                .iter()
                .filter(|candidate| candidate.digest == blob_digest)
            {
                if let Some(found) = prove_blob_decryptable(
                    keys,
                    workspace_id,
                    &purpose,
                    &blob_digest,
                    key_version,
                    candidate,
                    &envelope,
                )? {
                    resolved = Some(found);
                    break;
                }
            }
            let Some(resolved) = resolved else {
                // The envelope cannot be tied back to a durable BlobRef, so it
                // is not restorable content. Fail closed instead of shipping a
                // blob that a restore could not authenticate.
                return Err(StoreError::Integrity(format!(
                    "blob {relative_path} has no verifiable BlobRef metadata and cannot be backed up"
                )));
            };

            let target = staging.join(&relative_path);
            if let Some(parent) = target.parent() {
                ensure_private_directory(parent)?;
            }
            fs::write(&target, &envelope).map_err(|error| {
                StoreError::Io(format!("could not stage a blob envelope: {error}"))
            })?;

            descriptors.push(BackupBlobDescriptor {
                workspace_scope_digest: scope_digest.clone(),
                purpose: purpose.clone(),
                blob_digest,
                size_bytes: envelope.len() as u64,
                plaintext_size_bytes: resolved.size_bytes,
                media_type: resolved.media_type,
                envelope_digest,
                key_version,
                relative_path,
            });
            if descriptors.len() > BACKUP_MAX_BLOB_DESCRIPTORS {
                return Err(StoreError::Invalid(
                    "the backup carries more blobs than the contract allows".to_owned(),
                ));
            }
        }
    }

    descriptors.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(descriptors)
}

/// Gathers BlobRef candidates from every durable record that stores one.
///
/// The search is generic on purpose: any JSON column of an included table may
/// hold a `BlobRef` object, and the registry tables hold the `BlobRef` fields
/// in dedicated columns.
fn collect_blob_ref_candidates_from(
    snapshot: &Connection,
    workspace_id: &str,
) -> Result<Vec<BlobRefCandidate>, StoreError> {
    let mut candidates: BTreeSet<BlobRefCandidate> = BTreeSet::new();

    // This local registry is excluded from the archived database, but its
    // Workspace-owned content references are needed to discover Resource blobs.
    // Read them from the copied database state so another Workspace or a later
    // live update cannot nominate a candidate for this backup.
    if table_exists(snapshot, "resource_content_blob_registry")? {
        let mut statement = snapshot
            .prepare("SELECT digest, size_bytes, media_type FROM resource_content_blob_registry WHERE workspace_id = ?1")
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(params![workspace_id], |row| {
                Ok(BlobRefCandidate {
                    digest: row.get(0)?,
                    size_bytes: row.get::<_, i64>(1)? as u64,
                    media_type: row.get(2)?,
                })
            })
            .map_err(map_database_error)?;
        for row in rows {
            candidates.insert(row.map_err(map_database_error)?);
        }
    }

    if table_exists(snapshot, "resource_text_indexes")? {
        let mut statement = snapshot
            .prepare(
                "SELECT extracted_blob_digest, extracted_size_bytes FROM resource_text_indexes",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok(BlobRefCandidate {
                    digest: row.get(0)?,
                    size_bytes: row.get::<_, i64>(1)? as u64,
                    media_type: crate::resource_index::INDEX_MEDIA_TYPE.to_owned(),
                })
            })
            .map_err(map_database_error)?;
        for row in rows {
            candidates.insert(row.map_err(map_database_error)?);
        }
    }

    for table in included_tables(snapshot)? {
        for column in text_json_columns(snapshot, &table)? {
            let sql = format!(
                "SELECT \"{}\" FROM \"{}\" WHERE \"{}\" IS NOT NULL",
                escape_identifier(&column),
                escape_identifier(&table),
                escape_identifier(&column)
            );
            let mut statement = match snapshot.prepare(&sql) {
                Ok(statement) => statement,
                Err(_) => continue,
            };
            let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0)) else {
                continue;
            };
            for row in rows {
                let Ok(value) = row else { continue };
                let Ok(parsed) = serde_json::from_str::<Value>(&value) else {
                    continue;
                };
                collect_blob_refs_from_value(&parsed, &mut candidates);
            }
        }
    }

    Ok(candidates.into_iter().collect())
}

include!("backup_parts/part01.rs");
