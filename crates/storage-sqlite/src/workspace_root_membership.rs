//! Canonical FILE Resource and ResourceLocation materialization for METADATA scans.
//!
//! This module only stages canonical metadata and Runtime-local bindings. It never reads
//! file bytes, creates a ResourceRevision, infers deletion, or publishes private identity
//! or locator data. The caller must invoke it inside the existing fenced scan transaction.

use rusqlite::{OptionalExtension, Transaction, params};
use storage_core::{
    LocalFileIdentityBindingRecord, LocalResourceLocationBindingRecord, ResourceLocationRecord,
    ResourceRecord, StoreError, WorkspaceRootFileObservation,
};

pub(crate) const MAX_ROOT_FILE_CLEANUP_BATCH: usize = 250;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkspaceRootCleanupLocation {
    pub location_id: String,
    pub resource_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkspaceRootCleanupBatch {
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub after_location_id: Option<String>,
    pub expected_version: u64,
    pub locations: Vec<WorkspaceRootCleanupLocation>,
    pub has_more: bool,
}

pub(crate) struct MembershipMutation {
    pub resource_created: bool,
    pub location_created_or_rebound: bool,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    // Read by the reconciliation test module only; the production path needs the
    // changed records above.
    #[cfg(test)]
    pub observation: WorkspaceRootFileObservation,
    #[cfg(test)]
    pub locator_binding: LocalResourceLocationBindingRecord,
    #[cfg(test)]
    pub file_identity_binding: LocalFileIdentityBindingRecord,
}

/// Store-local view of the runtime-only Core candidate. It remains private to the
/// SQLite adapter so raw identity and locator values cannot acquire a Debug/Serde path.
pub(crate) struct WorkspaceRootFileMembershipCandidate {
    pub observation: WorkspaceRootFileObservation,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub locator_binding: LocalResourceLocationBindingRecord,
    pub file_identity_binding: LocalFileIdentityBindingRecord,
}

/// The `resource_locations` columns read before rebinding one path-specific location.
type PriorLocationRow = (String, Option<String>, Option<String>, String, String);

/// Reuses a FILE Resource by Workspace-scoped keyed FileIdentity and materializes one
/// path-specific location. Call only after the enclosing transaction has validated the
/// Workspace owner, active root/version, Runtime incarnation, and scan receipt.
pub(crate) fn reconcile_file_membership(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    workspace_root_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    candidate: WorkspaceRootFileMembershipCandidate,
) -> Result<MembershipMutation, StoreError> {
    let root_is_active: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM workspace_roots
               WHERE workspace_id = ?1 AND workspace_root_id = ?2 AND status = 'ACTIVE'
             )",
            params![workspace_id, workspace_root_id],
            |row| row.get(0),
        )
        .map_err(map_membership_database_error)?;
    if !root_is_active {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    validate_candidate(
        workspace_id,
        workspace_root_id,
        runtime_id,
        runtime_incarnation_id,
        &candidate,
    )?;

    let observation = &candidate.observation;
    let resource = &candidate.resource;
    let location = &candidate.location;
    let existing_resource: Option<(String, String)> = transaction
        .query_row(
            "SELECT resource_id, kind FROM resources
             WHERE workspace_id = ?1 AND identity_digest = ?2",
            params![workspace_id, observation.file_identity_digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_membership_database_error)?;

    let (resource_id, resource_created) = match existing_resource {
        Some((resource_id, kind)) if kind == "FILE" => (resource_id, false),
        Some(_) => {
            return Err(StoreError::Integrity(
                "FileIdentity is bound to a non-FILE Resource".to_owned(),
            ));
        }
        None => {
            transaction
                .execute(
                    "INSERT INTO resources(
                       resource_id, workspace_id, kind, provider_identity_json,
                       identity_digest, display_name, current_revision_id, sensitivity,
                       context_document_json, provenance_json, created_at, updated_at, version
                     ) VALUES (?1, ?2, 'FILE', ?3, ?4, ?5, NULL, ?6, NULL, ?7, ?8, ?8, 1)",
                    params![
                        resource.resource_id,
                        workspace_id,
                        String::from_utf8(super::super::canonical_json(
                            &resource.provider_identity,
                        )?)
                        .map_err(|error| StoreError::Invalid(error.to_string()))?,
                        observation.file_identity_digest,
                        resource.display_name,
                        resource.sensitivity,
                        String::from_utf8(super::super::canonical_json(&resource.provenance)?)
                            .map_err(|error| StoreError::Invalid(error.to_string()))?,
                        observation.observed_at,
                    ],
                )
                .map_err(map_membership_database_error)?;
            (resource.resource_id.clone(), true)
        }
    };

    let old_location: Option<PriorLocationRow> = transaction
        .query_row(
            "SELECT resource_id, runtime_id, provider_ref, locator_ref_id, availability
             FROM resource_locations WHERE location_id = ?1",
            [&location.location_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(map_membership_database_error)?;
    if old_location
        .as_ref()
        .is_some_and(|(old_resource_id, _, provider, locator, _)| {
            old_resource_id != &resource_id
                || provider.as_deref() != Some("litecowork.local_filesystem")
                || locator != &location.locator_ref_id
        })
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    // A root membership row is a revocation/cleanup index, not a cache that may be
    // repaired by silently rebinding it. Detect an inconsistent existing relation
    // before replacing either private identity binding below.
    let old_root_relation: Option<(String, String)> = transaction
        .query_row(
            "SELECT workspace_id, resource_id FROM workspace_root_file_locations
             WHERE workspace_root_id = ?1 AND location_id = ?2",
            params![workspace_root_id, location.location_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_membership_database_error)?;
    if old_root_relation
        .as_ref()
        .is_some_and(|(old_workspace_id, old_resource_id)| {
            old_workspace_id != workspace_id || old_resource_id != &resource_id
        })
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let location_created_or_rebound =
        old_location
            .as_ref()
            .is_none_or(|(old_resource_id, old_runtime, _, _, availability)| {
                old_resource_id != &resource_id
                    || old_runtime.as_deref() != Some(runtime_id)
                    || availability != "AVAILABLE"
            });
    let mut resolved_location = location.clone();
    resolved_location.resource_id = resource_id.clone();
    transaction
        .execute(
            "INSERT INTO resource_locations(
               location_id, resource_id, runtime_id, environment_id, connection_id,
               provider_ref, locator_ref_id, availability, writable,
               observed_revision_id, observed_digest, observed_at, last_checked_at
             ) VALUES (?1, ?2, ?3, NULL, NULL, 'litecowork.local_filesystem', ?4,
                       'AVAILABLE', 0, NULL, NULL, ?5, ?5)
             ON CONFLICT(location_id) DO UPDATE SET
               resource_id = excluded.resource_id,
               runtime_id = excluded.runtime_id,
               availability = 'AVAILABLE', writable = 0,
               observed_revision_id = NULL, observed_digest = NULL,
               observed_at = excluded.observed_at, last_checked_at = excluded.last_checked_at
             WHERE resource_locations.provider_ref = excluded.provider_ref
               AND resource_locations.locator_ref_id = excluded.locator_ref_id",
            params![
                location.location_id,
                resource_id,
                runtime_id,
                location.locator_ref_id,
                observation.observed_at,
            ],
        )
        .map_err(map_membership_database_error)?;
    let canonical_location: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT resource_id, runtime_id, locator_ref_id FROM resource_locations
             WHERE location_id = ?1",
            [&location.location_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_membership_database_error)?;
    if canonical_location.as_ref()
        != Some(&(
            resource_id.clone(),
            runtime_id.to_owned(),
            location.locator_ref_id.clone(),
        ))
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    // Bindings are replaced only after the new canonical location has passed the current
    // incarnation trigger. Raw values and locator bytes are confined to these tables.
    transaction
        .execute(
            "DELETE FROM resource_location_bindings WHERE location_id = ?1",
            [&location.location_id],
        )
        .map_err(map_membership_database_error)?;
    transaction
        .execute(
            "DELETE FROM file_identity_bindings WHERE location_id = ?1",
            [&location.location_id],
        )
        .map_err(map_membership_database_error)?;
    transaction
        .execute(
            "INSERT INTO resource_location_bindings(
               location_id, locator_ref_id, runtime_id, runtime_incarnation_id,
               private_locator, observed_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![
                location.location_id,
                location.locator_ref_id,
                runtime_id,
                runtime_incarnation_id,
                candidate.locator_binding.private_locator,
                observation.observed_at,
            ],
        )
        .map_err(map_membership_database_error)?;
    transaction
        .execute(
            "INSERT INTO file_identity_bindings(
               location_id, runtime_id, runtime_incarnation_id,
               raw_filesystem_instance_id, raw_volume_id, raw_file_id,
               raw_generation, platform_kind, observed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                location.location_id,
                runtime_id,
                runtime_incarnation_id,
                candidate.file_identity_binding.raw_filesystem_instance_id,
                candidate.file_identity_binding.raw_volume_id,
                candidate.file_identity_binding.raw_file_id,
                candidate.file_identity_binding.raw_generation,
                candidate.file_identity_binding.platform_kind,
                observation.observed_at,
            ],
        )
        .map_err(map_membership_database_error)?;

    // This explicit relation lets revocation synchronously remove all private bindings
    // without parsing or scanning private locator strings. The root status transaction
    // will use it to enqueue bounded public-projection cleanup.
    transaction
        .execute(
            "INSERT INTO workspace_root_file_locations(
               workspace_id, workspace_root_id, location_id, resource_id, observed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(workspace_root_id, location_id) DO UPDATE SET
               resource_id = excluded.resource_id,
               observed_at = excluded.observed_at
             WHERE workspace_root_file_locations.workspace_id = excluded.workspace_id",
            params![
                workspace_id,
                workspace_root_id,
                location.location_id,
                resource_id,
                observation.observed_at,
            ],
        )
        .map_err(map_membership_database_error)?;
    let relation: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT workspace_id, resource_id, observed_at
             FROM workspace_root_file_locations
             WHERE workspace_root_id = ?1 AND location_id = ?2",
            params![workspace_root_id, location.location_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_membership_database_error)?;
    if relation.as_ref()
        != Some(&(
            workspace_id.to_owned(),
            resource_id.clone(),
            observation.observed_at.clone(),
        ))
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let resolved_resource = super::super::load_resource_record(
        transaction,
        workspace_id,
        &resolved_location.resource_id,
    )?
    .ok_or_else(|| StoreError::Integrity("FILE Resource disappeared during scan".to_owned()))?;
    Ok(MembershipMutation {
        resource_created,
        location_created_or_rebound,
        resource: resolved_resource,
        location: resolved_location,
        // The test module asserts the resolved observation, which pins the Resource
        // identity this scan produced.
        #[cfg(test)]
        observation: {
            let mut resolved_observation = candidate.observation;
            resolved_observation.resource_id = Some(resource_id);
            resolved_observation
        },
        #[cfg(test)]
        locator_binding: candidate.locator_binding,
        #[cfg(test)]
        file_identity_binding: candidate.file_identity_binding,
    })
}

fn validate_candidate(
    workspace_id: &str,
    workspace_root_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    candidate: &WorkspaceRootFileMembershipCandidate,
) -> Result<(), StoreError> {
    let observation = &candidate.observation;
    let resource = &candidate.resource;
    let location = &candidate.location;
    let locator = &candidate.locator_binding;
    let identity = &candidate.file_identity_binding;
    if workspace_id.is_empty()
        || workspace_root_id.is_empty()
        || runtime_id.is_empty()
        || runtime_incarnation_id.is_empty()
        || observation.observation_id.is_empty()
        || !storage_core::is_sha256_digest(&observation.file_identity_digest)
        || observation.display_name.is_empty()
        || observation.display_name.contains('\0')
        || observation.private_relative_locator.is_empty()
        || observation.private_relative_locator.len() > 32 * 1024
        || i64::try_from(observation.size_bytes).is_err()
        || resource.workspace_id != workspace_id
        || resource.kind != "FILE"
        || resource.identity_digest.as_deref() != Some(observation.file_identity_digest.as_str())
        || observation.resource_id.as_deref() != Some(resource.resource_id.as_str())
        || resource.current_revision_id.is_some()
        || resource
            .provider_identity
            .get("provider_instance_id")
            .and_then(serde_json::Value::as_str)
            != Some("litecowork.local_filesystem")
        || resource
            .provider_identity
            .get("stable_object_id")
            .and_then(serde_json::Value::as_str)
            != Some(observation.file_identity_digest.as_str())
        || resource
            .provider_identity
            .get("confidence")
            .and_then(serde_json::Value::as_str)
            != Some("FILESYSTEM_ID")
        || location.resource_id != resource.resource_id
        || location.runtime_id != runtime_id
        || location.provider_ref != "litecowork.local_filesystem"
        || location.availability != "AVAILABLE"
        || location.writable
        || location.observed_revision_id.is_some()
        || location.observed_digest.is_some()
        || location.observed_at != observation.observed_at
        || location.location_id.is_empty()
        || location.locator_ref_id.is_empty()
        || locator.location_id != location.location_id
        || locator.locator_ref_id != location.locator_ref_id
        || locator.runtime_id != runtime_id
        || locator.runtime_incarnation_id != runtime_incarnation_id
        || locator.private_locator.is_empty()
        || locator.observed_at != observation.observed_at
        || identity.location_id != location.location_id
        || identity.runtime_id != runtime_id
        || identity.runtime_incarnation_id != runtime_incarnation_id
        || identity.raw_filesystem_instance_id.trim().is_empty()
        || identity.raw_file_id.trim().is_empty()
        || identity.platform_kind.trim().is_empty()
        || identity.observed_at != observation.observed_at
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot FILE membership proposal is invalid".to_owned(),
        ));
    }
    Ok(())
}

/// Enqueues idempotent cleanup after the caller has committed the immediate REVOKED policy
/// fence in the same transaction. Root-linked rows remain available to deny reads until
/// each bounded cleanup batch terminally revokes its ResourceLocation.
pub(crate) fn enqueue_workspace_root_file_cleanup(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    workspace_root_id: &str,
    now: &str,
) -> Result<(), StoreError> {
    if workspace_id.trim().is_empty()
        || workspace_root_id.trim().is_empty()
        || now.trim().is_empty()
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot cleanup identity is invalid".to_owned(),
        ));
    }
    let status: Option<String> = transaction
        .query_row(
            "SELECT status FROM workspace_roots
             WHERE workspace_id = ?1 AND workspace_root_id = ?2",
            params![workspace_id, workspace_root_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_membership_database_error)?;
    if status.as_deref() != Some("REVOKED") {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    transaction
        .execute(
            "INSERT INTO workspace_root_cleanup_outbox(
               workspace_id, workspace_root_id, after_location_id, status,
               created_at, updated_at, version
             ) VALUES (?1, ?2, NULL, 'PENDING', ?3, ?3, 1)
             ON CONFLICT(workspace_root_id) DO NOTHING",
            params![workspace_id, workspace_root_id, now],
        )
        .map_err(map_membership_database_error)?;
    let existing: Option<(String, String)> = transaction
        .query_row(
            "SELECT workspace_id, status FROM workspace_root_cleanup_outbox
             WHERE workspace_root_id = ?1",
            [workspace_root_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_membership_database_error)?;
    if existing.as_ref().is_none_or(|(stored_workspace, status)| {
        stored_workspace != workspace_id || !matches!(status.as_str(), "PENDING" | "COMPLETE")
    }) {
        return Err(StoreError::Integrity(
            "WorkspaceRoot cleanup outbox identity is inconsistent".to_owned(),
        ));
    }
    Ok(())
}

/// Removes every Runtime-incarnation private locator and raw identity binding for a
/// revoked root's indexed FILE locations, then ensures restart-safe public projection
/// cleanup is queued. The caller performs this in the same transaction as the root's
/// ACTIVE/PAUSED/UNAVAILABLE -> REVOKED policy transition.
pub(crate) fn fence_revoked_workspace_root_file_locations(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    workspace_root_id: &str,
    now: &str,
) -> Result<(), StoreError> {
    enqueue_workspace_root_file_cleanup(transaction, workspace_id, workspace_root_id, now)?;
    transaction
        .execute(
            "DELETE FROM resource_location_bindings
             WHERE location_id IN (
               SELECT location_id FROM workspace_root_file_locations
               WHERE workspace_id = ?1 AND workspace_root_id = ?2
             )",
            params![workspace_id, workspace_root_id],
        )
        .map_err(map_membership_database_error)?;
    transaction
        .execute(
            "DELETE FROM file_identity_bindings
             WHERE location_id IN (
               SELECT location_id FROM workspace_root_file_locations
               WHERE workspace_id = ?1 AND workspace_root_id = ?2
             )",
            params![workspace_id, workspace_root_id],
        )
        .map_err(map_membership_database_error)?;
    Ok(())
}

/// Reads one stable, bounded cleanup batch inside the caller's IMMEDIATE transaction.
/// The batch includes one lookahead member so `has_more` is exact without unbounded scans.
pub(crate) fn next_workspace_root_file_cleanup_batch(
    transaction: &Transaction<'_>,
    workspace_root_id: &str,
    limit: usize,
) -> Result<Option<WorkspaceRootCleanupBatch>, StoreError> {
    if limit == 0 || limit > MAX_ROOT_FILE_CLEANUP_BATCH {
        return Err(StoreError::Invalid(
            "WorkspaceRoot cleanup batch size is outside its bound".to_owned(),
        ));
    }
    let outbox: Option<(String, Option<String>, String, i64)> = transaction
        .query_row(
            "SELECT workspace_id, after_location_id, status, version
             FROM workspace_root_cleanup_outbox WHERE workspace_root_id = ?1",
            [workspace_root_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(map_membership_database_error)?;
    let Some((workspace_id, after_location_id, status, version)) = outbox else {
        return Ok(None);
    };
    if status == "COMPLETE" {
        return Ok(None);
    }
    if status != "PENDING" || version <= 0 {
        return Err(StoreError::Integrity(
            "WorkspaceRoot cleanup cursor is malformed".to_owned(),
        ));
    }
    let sql_limit = i64::try_from(limit + 1)
        .map_err(|_| StoreError::Invalid("cleanup batch size is invalid".to_owned()))?;
    let mut statement = transaction
        .prepare(
            "SELECT location_id, resource_id
             FROM workspace_root_file_locations
             WHERE workspace_id = ?1 AND workspace_root_id = ?2
               AND (?3 IS NULL OR location_id > ?3)
             ORDER BY location_id LIMIT ?4",
        )
        .map_err(map_membership_database_error)?;
    let mut locations = statement
        .query_map(
            params![
                workspace_id,
                workspace_root_id,
                after_location_id,
                sql_limit
            ],
            |row| {
                Ok(WorkspaceRootCleanupLocation {
                    location_id: row.get(0)?,
                    resource_id: row.get(1)?,
                })
            },
        )
        .map_err(map_membership_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_membership_database_error)?;
    let has_more = locations.len() > limit;
    if has_more {
        locations.pop();
    }
    Ok(Some(WorkspaceRootCleanupBatch {
        workspace_id,
        workspace_root_id: workspace_root_id.to_owned(),
        after_location_id,
        expected_version: u64::try_from(version).map_err(|_| {
            StoreError::Integrity("WorkspaceRoot cleanup version is invalid".to_owned())
        })?,
        locations,
        has_more,
    }))
}

/// Finishes a batch only after each location has its terminal availability, its matching
/// Resource location event, and no private locator or raw identity binding. Cursor advance,
/// relation removal and completion are committed with those transitions by the caller.
pub(crate) fn commit_workspace_root_file_cleanup_batch(
    transaction: &Transaction<'_>,
    batch: &WorkspaceRootCleanupBatch,
    now: &str,
) -> Result<(), StoreError> {
    if batch.workspace_id.trim().is_empty()
        || batch.workspace_root_id.trim().is_empty()
        || now.trim().is_empty()
        || batch.locations.len() > MAX_ROOT_FILE_CLEANUP_BATCH
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot cleanup batch is invalid".to_owned(),
        ));
    }
    let version = i64::try_from(batch.expected_version)
        .map_err(|_| StoreError::Invalid("cleanup version is invalid".to_owned()))?;
    if version <= 0 {
        return Err(StoreError::Invalid(
            "cleanup version must be positive".to_owned(),
        ));
    }
    let mut prior_cursor = batch.after_location_id.as_deref();
    for location in &batch.locations {
        if location.location_id.trim().is_empty()
            || location.resource_id.trim().is_empty()
            || prior_cursor.is_some_and(|cursor| location.location_id.as_str() <= cursor)
        {
            return Err(StoreError::Integrity(
                "WorkspaceRoot cleanup batch order is invalid".to_owned(),
            ));
        }
        prior_cursor = Some(&location.location_id);
        let state: Option<(String, i64, i64, i64)> = transaction
            .query_row(
                "SELECT availability,
                        (SELECT COUNT(*) FROM resource_location_bindings b WHERE b.location_id = l.location_id),
                        (SELECT COUNT(*) FROM file_identity_bindings f WHERE f.location_id = l.location_id),
                        (SELECT COUNT(*) FROM domain_events e
                         WHERE e.entity_type = 'Resource' AND e.entity_id = l.resource_id
                           AND e.type = 'resource.location.changed.v1'
                           AND json_extract(e.payload_json, '$.location_id') = l.location_id
                           AND json_extract(e.payload_json, '$.availability') = 'REVOKED')
                 FROM resource_locations l
                 WHERE l.location_id = ?1 AND l.resource_id = ?2",
                params![location.location_id, location.resource_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(map_membership_database_error)?;
        if state
            .as_ref()
            .is_none_or(|(availability, locators, identities, events)| {
                availability != "REVOKED" || *locators != 0 || *identities != 0 || *events <= 0
            })
        {
            return Err(StoreError::Integrity(
                "WorkspaceRoot cleanup location is not durably revoked".to_owned(),
            ));
        }
        let removed = transaction
            .execute(
                "DELETE FROM workspace_root_file_locations
                 WHERE workspace_id = ?1 AND workspace_root_id = ?2
                   AND location_id = ?3 AND resource_id = ?4",
                params![
                    batch.workspace_id,
                    batch.workspace_root_id,
                    location.location_id,
                    location.resource_id
                ],
            )
            .map_err(map_membership_database_error)?;
        if removed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(batch.expected_version),
                actual: None,
            });
        }
    }
    let after_location_id = batch
        .locations
        .last()
        .map(|location| location.location_id.as_str())
        .or(batch.after_location_id.as_deref());
    let remaining: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM workspace_root_file_locations
               WHERE workspace_id = ?1 AND workspace_root_id = ?2
                 AND (?3 IS NULL OR location_id > ?3)
             )",
            params![
                batch.workspace_id,
                batch.workspace_root_id,
                after_location_id
            ],
            |row| row.get(0),
        )
        .map_err(map_membership_database_error)?;
    if remaining != batch.has_more {
        return Err(StoreError::Conflict {
            expected: Some(batch.expected_version),
            actual: None,
        });
    }
    let status = if remaining { "PENDING" } else { "COMPLETE" };
    let changed = transaction
        .execute(
            "UPDATE workspace_root_cleanup_outbox
             SET after_location_id = ?1, status = ?2, updated_at = ?3, version = version + 1
             WHERE workspace_root_id = ?4 AND workspace_id = ?5
               AND after_location_id IS ?6 AND version = ?7 AND version < 9223372036854775807
               AND status = 'PENDING'",
            params![
                after_location_id,
                status,
                now,
                batch.workspace_root_id,
                batch.workspace_id,
                batch.after_location_id,
                version,
            ],
        )
        .map_err(map_membership_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(batch.expected_version),
            actual: None,
        });
    }
    Ok(())
}

fn map_membership_database_error(error: rusqlite::Error) -> StoreError {
    match error {
        rusqlite::Error::SqliteFailure(ref failure, _)
            if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            StoreError::Conflict {
                expected: None,
                actual: None,
            }
        }
        other => StoreError::Invalid(format!("WorkspaceRoot membership database error: {other}")),
    }
}

include!("workspace_root_membership_tests.rs");
