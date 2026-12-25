fn open_and_migrate(path: &Path, config: &SqliteConfig) -> Result<Connection, StoreError> {
    validate_database_file_path(path)?;
    let mut connection = Connection::open(path).map_err(map_database_error)?;
    restrict_database_file(path)?;
    connection
        .busy_timeout(config.busy_timeout)
        .map_err(map_database_error)?;
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(map_database_error)?;
    let foreign_keys: i64 = connection
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .map_err(map_database_error)?;
    if foreign_keys != 1 {
        return Err(StoreError::CorruptSchema(
            "foreign-key enforcement is unavailable".to_owned(),
        ));
    }
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(map_database_error)?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        let selected: String = connection
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(map_database_error)?;
        if !selected.eq_ignore_ascii_case("wal") {
            return Err(StoreError::CorruptSchema(
                "SQLite did not enable WAL mode".to_owned(),
            ));
        }
    }
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(map_database_error)?;
    // Bound WAL growth; 1000 pages is a conservative default for local desktop.
    connection
        .pragma_update(None, "wal_autocheckpoint", 1000)
        .map_err(map_database_error)?;
    let autocheckpoint: i64 = connection
        .pragma_query_value(None, "wal_autocheckpoint", |row| row.get(0))
        .map_err(map_database_error)?;
    if autocheckpoint != 1000 {
        return Err(StoreError::CorruptSchema(
            "SQLite wal_autocheckpoint was not applied".to_owned(),
        ));
    }
    validate_sqlite_runtime(&connection)?;
    migrate(&mut connection)?;
    validate_schema(&connection)?;
    Ok(connection)
}

fn ensure_private_directory(path: &Path) -> Result<(), StoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(StoreError::Io(
                    "SQLite state path must be a real directory".to_owned(),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(StoreError::Io(
                        "SQLite state directory grants group or other access".to_owned(),
                    ));
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true).mode(0o700);
                builder.create(path).map_err(map_io_error)?;
            }
            #[cfg(not(unix))]
            fs::create_dir_all(path).map_err(map_io_error)?;
            ensure_private_directory(path)
        }
        Err(error) => Err(map_io_error(error)),
    }
}

fn restrict_database_file(path: &Path) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path).map_err(map_io_error)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(StoreError::Io(
            "SQLite database path must be a regular file".to_owned(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(map_io_error)?;
    }
    Ok(())
}

fn validate_database_file_path(path: &Path) -> Result<(), StoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => Err(
            StoreError::Io("SQLite database path must be a regular file".to_owned()),
        ),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(map_io_error(error)),
    }
}

fn map_io_error(error: std::io::Error) -> StoreError {
    StoreError::Io(error.to_string())
}

fn validate_sqlite_runtime(connection: &Connection) -> Result<(), StoreError> {
    let version: String = connection
        .query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .map_err(map_database_error)?;
    let parts: Vec<u32> = version
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect();
    let actual = (
        parts.first().copied().unwrap_or(0),
        parts.get(1).copied().unwrap_or(0),
        parts.get(2).copied().unwrap_or(0),
    );
    if actual < (3, 38, 0) {
        return Err(StoreError::CorruptSchema(format!(
            "SQLite {version} is older than the required 3.38"
        )));
    }
    let json_functions: i64 = connection
        .query_row("SELECT json_valid('{}')", [], |row| row.get(0))
        .map_err(map_database_error)?;
    if json_functions != 1 {
        return Err(StoreError::CorruptSchema(
            "SQLite JSON functions are unavailable".to_owned(),
        ));
    }
    Ok(())
}

fn migrate(connection: &mut Connection) -> Result<(), StoreError> {
    migrate_with_failpoint(connection, None)
}

/// Fail-closed downgrade guard: refuses to open a SQLite database whose
/// `PRAGMA user_version` is newer than the binary's supported `expected_version`.
pub fn refuse_newer_schema(
    connection: &Connection,
    expected_version: i64,
) -> Result<i64, StoreError> {
    let schema_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if schema_version > expected_version {
        return Err(StoreError::UnsupportedSchema(schema_version));
    }
    Ok(schema_version)
}

fn migrate_with_failpoint(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let schema_version = refuse_newer_schema(connection, SCHEMA_VERSION)?;

    if schema_version == SCHEMA_VERSION {
        verify_migration_record(connection, 1, V1_MIGRATION_NAME, SQLITE_V1_DDL, false)?;
        verify_migration_record(connection, 2, V2_MIGRATION_NAME, SQLITE_V2_DDL, false)?;
        verify_migration_record(connection, 3, V3_MIGRATION_NAME, SQLITE_V3_DDL, false)?;
        verify_migration_record(connection, 4, V4_MIGRATION_NAME, SQLITE_V4_DDL, false)?;
        verify_migration_record(connection, 5, V5_MIGRATION_NAME, SQLITE_V5_DDL, false)?;
        verify_migration_record(connection, 6, V6_MIGRATION_NAME, SQLITE_V6_DDL, false)?;
        verify_migration_record(connection, 7, V7_MIGRATION_NAME, SQLITE_V7_DDL, false)?;
        verify_migration_record(connection, 8, V8_MIGRATION_NAME, SQLITE_V8_DDL, false)?;
        verify_migration_record(connection, 9, V9_MIGRATION_NAME, SQLITE_V9_DDL, false)?;
        verify_migration_record(connection, 10, V10_MIGRATION_NAME, SQLITE_V10_DDL, false)?;
        verify_migration_record(connection, 11, V11_MIGRATION_NAME, SQLITE_V11_DDL, false)?;
        verify_migration_record(connection, 12, V12_MIGRATION_NAME, SQLITE_V12_DDL, false)?;
        verify_migration_record(connection, 13, V13_MIGRATION_NAME, SQLITE_V13_DDL, false)?;
        verify_migration_record(connection, 14, V14_MIGRATION_NAME, SQLITE_V14_DDL, false)?;
        verify_migration_record(connection, 15, V15_MIGRATION_NAME, SQLITE_V15_DDL, false)?;
        verify_migration_record(connection, 16, V16_MIGRATION_NAME, SQLITE_V16_DDL, false)?;
        verify_migration_record(connection, 17, V17_MIGRATION_NAME, SQLITE_V17_DDL, false)?;
        verify_migration_record(connection, 18, V18_MIGRATION_NAME, SQLITE_V18_DDL, false)?;
        verify_migration_record(connection, 19, V19_MIGRATION_NAME, SQLITE_V19_DDL, false)?;
        verify_migration_record(connection, 20, V20_MIGRATION_NAME, SQLITE_V20_DDL, false)?;
        verify_migration_record(connection, 21, V21_MIGRATION_NAME, SQLITE_V21_DDL, false)?;
        verify_migration_record(connection, 22, V22_MIGRATION_NAME, SQLITE_V22_DDL, false)?;
        verify_migration_record(connection, 23, V23_MIGRATION_NAME, SQLITE_V23_DDL, false)?;
        verify_migration_record(connection, 24, V24_MIGRATION_NAME, SQLITE_V24_DDL, false)?;
        verify_migration_record(connection, 25, V25_MIGRATION_NAME, SQLITE_V25_DDL, false)?;
        verify_migration_record(connection, 26, V26_MIGRATION_NAME, SQLITE_V26_DDL, false)?;
        verify_migration_record(connection, 27, V27_MIGRATION_NAME, SQLITE_V27_DDL, false)?;
        verify_migration_record(connection, 28, V28_MIGRATION_NAME, SQLITE_V28_DDL, false)?;
        verify_migration_record(connection, 29, V29_MIGRATION_NAME, SQLITE_V29_DDL, false)?;
        verify_migration_record(connection, 30, V30_MIGRATION_NAME, SQLITE_V30_DDL, false)?;
        verify_migration_record(connection, 31, V31_MIGRATION_NAME, SQLITE_V31_DDL, false)?;
        verify_migration_record(connection, 32, V32_MIGRATION_NAME, SQLITE_V32_DDL, false)?;
        verify_migration_record(connection, 33, V33_MIGRATION_NAME, SQLITE_V33_DDL, false)?;
        verify_migration_record(connection, 34, V34_MIGRATION_NAME, SQLITE_V34_DDL, false)?;
        verify_migration_record(connection, 35, V35_MIGRATION_NAME, SQLITE_V35_DDL, false)?;
        verify_migration_record(connection, 36, V36_MIGRATION_NAME, SQLITE_V36_DDL, false)?;
        verify_migration_record(connection, 37, V37_MIGRATION_NAME, SQLITE_V37_DDL, false)?;
        verify_migration_record(connection, 38, V38_MIGRATION_NAME, SQLITE_V38_DDL, false)?;
        verify_migration_record(connection, 39, V39_MIGRATION_NAME, SQLITE_V39_DDL, false)?;
        verify_migration_record(connection, 40, V40_MIGRATION_NAME, SQLITE_V40_DDL, false)?;
        verify_migration_record(connection, 41, V41_MIGRATION_NAME, SQLITE_V41_DDL, false)?;
        verify_migration_record(connection, 42, V42_MIGRATION_NAME, SQLITE_V42_DDL, false)?;
        verify_migration_record(connection, 43, V43_MIGRATION_NAME, SQLITE_V43_DDL, false)?;
        verify_migration_record(connection, 44, V44_MIGRATION_NAME, SQLITE_V44_DDL, false)?;
        verify_migration_record(connection, 45, V45_MIGRATION_NAME, SQLITE_V45_DDL, false)?;
        verify_migration_record(connection, 46, V46_MIGRATION_NAME, SQLITE_V46_DDL, true)?;
        return Ok(());
    }

    if schema_version == 0 {
        let object_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if object_count != 0 {
            return Err(StoreError::CorruptSchema(
                "unversioned database is not empty".to_owned(),
            ));
        }

        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_database_error)?;
        transaction
            .execute_batch(SQLITE_V1_DDL)
            .map_err(map_database_error)?;
        record_migration(&transaction, 1, V1_MIGRATION_NAME, SQLITE_V1_DDL)?;
        transaction
            .execute_batch(SQLITE_V2_DDL)
            .map_err(map_database_error)?;
        record_migration(&transaction, 2, V2_MIGRATION_NAME, SQLITE_V2_DDL)?;
        transaction
            .execute_batch(SQLITE_V3_DDL)
            .map_err(map_database_error)?;
        fail_if(failpoint, Failpoint::DuringMigration)?;
        record_migration(&transaction, 3, V3_MIGRATION_NAME, SQLITE_V3_DDL)?;
        transaction
            .pragma_update(None, "user_version", V3_SCHEMA_VERSION)
            .map_err(map_database_error)?;
        transaction.commit().map_err(map_database_error)?;
    } else {
        verify_migration_record(connection, 1, V1_MIGRATION_NAME, SQLITE_V1_DDL, false)?;
        if schema_version >= 2 {
            verify_migration_record(connection, 2, V2_MIGRATION_NAME, SQLITE_V2_DDL, false)?;
        }
        if schema_version >= 3 {
            verify_migration_record(
                connection,
                3,
                V3_MIGRATION_NAME,
                SQLITE_V3_DDL,
                schema_version == 3,
            )?;
        }
        if schema_version >= 4 {
            verify_migration_record(
                connection,
                4,
                V4_MIGRATION_NAME,
                SQLITE_V4_DDL,
                schema_version == 4,
            )?;
        }
        if schema_version >= 5 {
            verify_migration_record(
                connection,
                5,
                V5_MIGRATION_NAME,
                SQLITE_V5_DDL,
                schema_version == 5,
            )?;
        }
        if schema_version >= 6 {
            verify_migration_record(
                connection,
                6,
                V6_MIGRATION_NAME,
                SQLITE_V6_DDL,
                schema_version == 6,
            )?;
        }
        if schema_version >= 7 {
            verify_migration_record(
                connection,
                7,
                V7_MIGRATION_NAME,
                SQLITE_V7_DDL,
                schema_version == 7,
            )?;
        }
        if schema_version >= 8 {
            verify_migration_record(
                connection,
                8,
                V8_MIGRATION_NAME,
                SQLITE_V8_DDL,
                schema_version == 8,
            )?;
        }
        if schema_version >= 9 {
            verify_migration_record(
                connection,
                9,
                V9_MIGRATION_NAME,
                SQLITE_V9_DDL,
                schema_version == 9,
            )?;
        }
        if schema_version >= 10 {
            verify_migration_record(
                connection,
                10,
                V10_MIGRATION_NAME,
                SQLITE_V10_DDL,
                schema_version == 10,
            )?;
        }
        if schema_version >= 11 {
            verify_migration_record(
                connection,
                11,
                V11_MIGRATION_NAME,
                SQLITE_V11_DDL,
                schema_version == 11,
            )?;
        }
        if schema_version >= 12 {
            verify_migration_record(
                connection,
                12,
                V12_MIGRATION_NAME,
                SQLITE_V12_DDL,
                schema_version == 12,
            )?;
        }
        if schema_version >= 13 {
            verify_migration_record(
                connection,
                13,
                V13_MIGRATION_NAME,
                SQLITE_V13_DDL,
                schema_version == 13,
            )?;
        }
        if schema_version >= 14 {
            verify_migration_record(
                connection,
                14,
                V14_MIGRATION_NAME,
                SQLITE_V14_DDL,
                schema_version == 14,
            )?;
        }
        if schema_version >= 15 {
            verify_migration_record(
                connection,
                15,
                V15_MIGRATION_NAME,
                SQLITE_V15_DDL,
                schema_version == 15,
            )?;
        }
        if schema_version >= 16 {
            verify_migration_record(
                connection,
                16,
                V16_MIGRATION_NAME,
                SQLITE_V16_DDL,
                schema_version == 16,
            )?;
        }
        if schema_version >= 17 {
            verify_migration_record(connection, 17, V17_MIGRATION_NAME, SQLITE_V17_DDL, false)?;
        }
        if schema_version >= 18 {
            verify_migration_record(
                connection,
                18,
                V18_MIGRATION_NAME,
                SQLITE_V18_DDL,
                schema_version == V18_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 19 {
            verify_migration_record(
                connection,
                19,
                V19_MIGRATION_NAME,
                SQLITE_V19_DDL,
                schema_version == V19_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 20 {
            verify_migration_record(
                connection,
                20,
                V20_MIGRATION_NAME,
                SQLITE_V20_DDL,
                schema_version == V20_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 21 {
            verify_migration_record(
                connection,
                21,
                V21_MIGRATION_NAME,
                SQLITE_V21_DDL,
                schema_version == V21_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 22 {
            verify_migration_record(connection, 22, V22_MIGRATION_NAME, SQLITE_V22_DDL, false)?;
        }
        if schema_version >= 23 {
            verify_migration_record(
                connection,
                23,
                V23_MIGRATION_NAME,
                SQLITE_V23_DDL,
                schema_version == V23_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 24 {
            verify_migration_record(
                connection,
                24,
                V24_MIGRATION_NAME,
                SQLITE_V24_DDL,
                schema_version == V24_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 25 {
            verify_migration_record(
                connection,
                25,
                V25_MIGRATION_NAME,
                SQLITE_V25_DDL,
                schema_version == V25_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 26 {
            verify_migration_record(
                connection,
                26,
                V26_MIGRATION_NAME,
                SQLITE_V26_DDL,
                schema_version == V26_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 27 {
            verify_migration_record(
                connection,
                27,
                V27_MIGRATION_NAME,
                SQLITE_V27_DDL,
                schema_version == V27_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 28 {
            verify_migration_record(
                connection,
                28,
                V28_MIGRATION_NAME,
                SQLITE_V28_DDL,
                schema_version == V28_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 29 {
            verify_migration_record(
                connection,
                29,
                V29_MIGRATION_NAME,
                SQLITE_V29_DDL,
                schema_version == V29_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 30 {
            verify_migration_record(
                connection,
                30,
                V30_MIGRATION_NAME,
                SQLITE_V30_DDL,
                schema_version == V30_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 31 {
            verify_migration_record(
                connection,
                31,
                V31_MIGRATION_NAME,
                SQLITE_V31_DDL,
                schema_version == V31_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 32 {
            verify_migration_record(
                connection,
                32,
                V32_MIGRATION_NAME,
                SQLITE_V32_DDL,
                schema_version == V32_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 33 {
            verify_migration_record(
                connection,
                33,
                V33_MIGRATION_NAME,
                SQLITE_V33_DDL,
                schema_version == V33_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 34 {
            verify_migration_record(
                connection,
                34,
                V34_MIGRATION_NAME,
                SQLITE_V34_DDL,
                schema_version == V34_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 35 {
            verify_migration_record(
                connection,
                35,
                V35_MIGRATION_NAME,
                SQLITE_V35_DDL,
                schema_version == V35_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 36 {
            verify_migration_record(
                connection,
                36,
                V36_MIGRATION_NAME,
                SQLITE_V36_DDL,
                schema_version == V36_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 37 {
            verify_migration_record(
                connection,
                37,
                V37_MIGRATION_NAME,
                SQLITE_V37_DDL,
                schema_version == V37_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 38 {
            verify_migration_record(
                connection,
                38,
                V38_MIGRATION_NAME,
                SQLITE_V38_DDL,
                schema_version == V38_SCHEMA_VERSION,
            )?;
        }
        if schema_version >= 39 {
            verify_migration_record(
                connection,
                39,
                V39_MIGRATION_NAME,
                SQLITE_V39_DDL,
                schema_version == V39_SCHEMA_VERSION,
            )?;
        }
        if schema_version == 1 {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            transaction
                .execute_batch(SQLITE_V2_DDL)
                .map_err(map_database_error)?;
            record_migration(&transaction, 2, V2_MIGRATION_NAME, SQLITE_V2_DDL)?;
            transaction
                .execute_batch(SQLITE_V3_DDL)
                .map_err(map_database_error)?;
            fail_if(failpoint, Failpoint::DuringMigration)?;
            record_migration(&transaction, 3, V3_MIGRATION_NAME, SQLITE_V3_DDL)?;
            transaction
                .pragma_update(None, "user_version", V3_SCHEMA_VERSION)
                .map_err(map_database_error)?;
            transaction.commit().map_err(map_database_error)?;
        } else if schema_version == 2 {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            transaction
                .execute_batch(SQLITE_V3_DDL)
                .map_err(map_database_error)?;
            fail_if(failpoint, Failpoint::DuringMigration)?;
            record_migration(&transaction, 3, V3_MIGRATION_NAME, SQLITE_V3_DDL)?;
            transaction
                .pragma_update(None, "user_version", V3_SCHEMA_VERSION)
                .map_err(map_database_error)?;
            transaction.commit().map_err(map_database_error)?;
        }
    }

    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V3_SCHEMA_VERSION {
        migrate_installation_scoped_runtimes(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V4_SCHEMA_VERSION {
        migrate_plan_integrity(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V5_SCHEMA_VERSION {
        migrate_resource_location_unavailable(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V6_SCHEMA_VERSION {
        migrate_encrypted_resource_text_index(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V7_SCHEMA_VERSION {
        migrate_immutable_routine_revisions(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V8_SCHEMA_VERSION {
        migrate_effect_evidence_guards(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V9_SCHEMA_VERSION {
        migrate_goal_artifact_links(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V10_SCHEMA_VERSION {
        migrate_automation_occurrence_revision(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V11_SCHEMA_VERSION {
        migrate_rich_presentation(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V12_SCHEMA_VERSION {
        migrate_environment_identity_guard(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V13_SCHEMA_VERSION {
        migrate_trust_policy_audit_provenance(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V14_SCHEMA_VERSION {
        migrate_invocation_transition_guards(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V15_SCHEMA_VERSION {
        migrate_agent_registry(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V16_SCHEMA_VERSION {
        migrate_resource_content_blob_registry(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V17_SCHEMA_VERSION {
        migrate_resource_upload_chunk_purge_registry(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V18_SCHEMA_VERSION {
        migrate_resource_index_blob_registry(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V19_SCHEMA_VERSION {
        migrate_verification_run_lifecycle(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V20_SCHEMA_VERSION {
        migrate_workspace_root_observations(connection, failpoint)?;
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V21_SCHEMA_VERSION {
        migrate_verification_run_evidence_binding(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V22_SCHEMA_VERSION
            | V23_SCHEMA_VERSION
            | V24_SCHEMA_VERSION
            | V25_SCHEMA_VERSION
            | V26_SCHEMA_VERSION
            | V27_SCHEMA_VERSION
            | V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V22_SCHEMA_VERSION {
        migrate_workspace_root_file_membership(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V23_SCHEMA_VERSION
            | V24_SCHEMA_VERSION
            | V25_SCHEMA_VERSION
            | V26_SCHEMA_VERSION
            | V27_SCHEMA_VERSION
            | V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V23_SCHEMA_VERSION {
        migrate_delegation_results(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V24_SCHEMA_VERSION
            | V25_SCHEMA_VERSION
            | V26_SCHEMA_VERSION
            | V27_SCHEMA_VERSION
            | V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V24_SCHEMA_VERSION {
        migrate_resource_edges(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V25_SCHEMA_VERSION
            | V26_SCHEMA_VERSION
            | V27_SCHEMA_VERSION
            | V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V25_SCHEMA_VERSION {
        migrate_invocation_dispatch_admission(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V26_SCHEMA_VERSION
            | V27_SCHEMA_VERSION
            | V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V26_SCHEMA_VERSION {
        migrate_automation_test_runs(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V27_SCHEMA_VERSION
            | V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V27_SCHEMA_VERSION {
        migrate_workspace_delegation_settings(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V28_SCHEMA_VERSION
            | V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V28_SCHEMA_VERSION {
        migrate_conversation_durable_turn(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V29_SCHEMA_VERSION
            | V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V29_SCHEMA_VERSION {
        migrate_conversation_turn_activity(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V30_SCHEMA_VERSION
            | V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V30_SCHEMA_VERSION {
        migrate_conversation_history_state(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V31_SCHEMA_VERSION
            | V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V31_SCHEMA_VERSION {
        migrate_conversation_coedit(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V32_SCHEMA_VERSION
            | V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V32_SCHEMA_VERSION {
        migrate_task_session_environment_binding(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V33_SCHEMA_VERSION
            | V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V33_SCHEMA_VERSION {
        migrate_resolved_task_delegation_policy_snapshot(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V34_SCHEMA_VERSION
            | V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V34_SCHEMA_VERSION {
        migrate_agent_auth_observations(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V35_SCHEMA_VERSION
            | V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V35_SCHEMA_VERSION {
        migrate_agent_credential_submission_receipts(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V36_SCHEMA_VERSION
            | V37_SCHEMA_VERSION
            | V38_SCHEMA_VERSION
            | V39_SCHEMA_VERSION
            | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V36_SCHEMA_VERSION {
        migrate_connection_auth_attempts(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V37_SCHEMA_VERSION | V38_SCHEMA_VERSION | V39_SCHEMA_VERSION | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V37_SCHEMA_VERSION {
        migrate_connector_read_invocation_dispatch(connection, failpoint)?;
    } else if !matches!(
        current_version,
        V38_SCHEMA_VERSION | V39_SCHEMA_VERSION | V40_SCHEMA_VERSION
    ) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V38_SCHEMA_VERSION {
        migrate_context_attachments_and_retrieval_receipts(connection, failpoint)?;
    } else if !matches!(current_version, V39_SCHEMA_VERSION | V40_SCHEMA_VERSION) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V39_SCHEMA_VERSION {
        migrate_artifact_conversation_origin_and_export_receipts(connection, failpoint)?;
    } else if current_version != V40_SCHEMA_VERSION {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V40_SCHEMA_VERSION {
        migrate_pending_plan_proposals(connection, failpoint)?;
    } else if current_version != V41_SCHEMA_VERSION {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V41_SCHEMA_VERSION {
        migrate_verifier_evidence_admission(connection, failpoint)?;
    } else if current_version != V42_SCHEMA_VERSION {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V42_SCHEMA_VERSION {
        migrate_task_control_storage(connection, failpoint)?;
    } else if current_version != V43_SCHEMA_VERSION {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V43_SCHEMA_VERSION {
        migrate_conversation_purge_storage(connection, failpoint)?;
    } else if current_version != V44_SCHEMA_VERSION {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V44_SCHEMA_VERSION {
        migrate_conversation_search_storage(connection, failpoint)?;
    } else if !matches!(current_version, V45_SCHEMA_VERSION | V46_SCHEMA_VERSION) {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    let current_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if current_version == V45_SCHEMA_VERSION {
        migrate_byoa_next_gen_superset(connection, failpoint)?;
    } else if current_version != V46_SCHEMA_VERSION {
        return Err(StoreError::CorruptSchema(format!(
            "migration stopped at unexpected schema version {current_version}"
        )));
    }
    Ok(())
}

/// Version forty-three adds Feature 015 task-control storage (015-T02).
fn migrate_task_control_storage(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V43_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV43Migration)?;
    record_migration(&transaction, 43, V43_MIGRATION_NAME, SQLITE_V43_DDL)?;
    transaction
        .pragma_update(None, "user_version", V43_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version forty-four adds Feature 014 conversation purge storage (014-T06).
fn migrate_conversation_purge_storage(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V44_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV44Migration)?;
    record_migration(&transaction, 44, V44_MIGRATION_NAME, SQLITE_V44_DDL)?;
    transaction
        .pragma_update(None, "user_version", V44_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version forty-five adds Feature 014 conversation search storage (014-T04).
fn migrate_conversation_search_storage(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V45_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV45Migration)?;
    record_migration(&transaction, 45, V45_MIGRATION_NAME, SQLITE_V45_DDL)?;
    transaction
        .pragma_update(None, "user_version", V45_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version forty-six promotes the Wave 8 BYOA Next-Gen V1 Release Superset schema (53 additive tables).
fn migrate_byoa_next_gen_superset(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V46_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV46Migration)?;
    record_migration(&transaction, 46, V46_MIGRATION_NAME, SQLITE_V46_DDL)?;
    transaction
        .pragma_update(None, "user_version", V46_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

