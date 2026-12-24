fn collect_blob_refs_from_value(value: &Value, candidates: &mut BTreeSet<BlobRefCandidate>) {
    match value {
        Value::Object(map) => {
            let digest = map.get("digest").and_then(Value::as_str);
            let size = map.get("size_bytes").and_then(Value::as_u64);
            let media = map.get("media_type").and_then(Value::as_str);
            if let (Some(digest), Some(size), Some(media)) = (digest, size, media)
                && digest.starts_with("sha256:")
                && !media.is_empty()
            {
                candidates.insert(BlobRefCandidate {
                    digest: digest.to_owned(),
                    size_bytes: size,
                    media_type: media.to_owned(),
                });
            }
            for nested in map.values() {
                collect_blob_refs_from_value(nested, candidates);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_blob_refs_from_value(item, candidates);
            }
        }
        _ => {}
    }
}

fn included_tables(_connection: &Connection) -> Result<Vec<String>, StoreError> {
    Ok(BACKUP_WORKSPACE_SCOPED_TABLES
        .iter()
        .map(|table| table.table.to_owned())
        .collect())
}

fn text_json_columns(connection: &Connection, table: &str) -> Result<Vec<String>, StoreError> {
    let mut statement = connection
        .prepare(&format!(
            "PRAGMA table_info(\"{}\")",
            escape_identifier(table)
        ))
        .map_err(map_database_error)?;
    let rows = statement
        .query_map([], |row| {
            let name: String = row.get(1)?;
            let declared: String = row.get(2)?;
            Ok((name, declared))
        })
        .map_err(map_database_error)?;
    let columns = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    Ok(columns
        .into_iter()
        .filter(|(name, declared)| declared.eq_ignore_ascii_case("TEXT") && name.ends_with("_json"))
        .map(|(name, _)| name)
        .collect())
}

/// Proves that a blob envelope authenticates with the given `BlobRef`.
fn prove_blob_decryptable(
    keys: &dyn WorkspaceBlobKeyProvider,
    workspace_id: &str,
    purpose: &str,
    blob_digest: &str,
    key_version: u32,
    candidate: &BlobRefCandidate,
    envelope: &[u8],
) -> Result<Option<BlobRefCandidate>, StoreError> {
    let Ok(key) = keys.key_by_version(workspace_id, purpose_to_blob_purpose(purpose)?, key_version)
    else {
        return Ok(None);
    };
    if envelope.len() < BLOB_HEADER_LEN + TAG_LEN {
        return Ok(None);
    }
    let nonce = XNonce::from_slice(&envelope[8..BLOB_HEADER_LEN]);
    let cipher = XChaCha20Poly1305::new_from_slice(key.bytes.as_ref())
        .map_err(|_| StoreError::Blob("invalid workspace encryption key".to_owned()))?;
    let aad = blob_associated_data(
        workspace_id,
        purpose,
        blob_digest,
        candidate.size_bytes,
        &candidate.media_type,
    );
    let Ok(plaintext) = cipher.decrypt(
        nonce,
        Payload {
            msg: &envelope[BLOB_HEADER_LEN..],
            aad: &aad,
        },
    ) else {
        return Ok(None);
    };
    if plaintext.len() as u64 != candidate.size_bytes || digest_bytes(&plaintext) != blob_digest {
        return Ok(None);
    }
    Ok(Some(candidate.clone()))
}

fn purpose_to_blob_purpose(purpose: &str) -> Result<BlobPurpose, StoreError> {
    match purpose {
        "AGGREGATE_STATE" => Ok(BlobPurpose::AggregateState),
        "ARTIFACT" => Ok(BlobPurpose::Artifact),
        "RESOURCE" => Ok(BlobPurpose::Resource),
        "RESOURCE_INDEX" => Ok(BlobPurpose::ResourceIndex),
        "CHECKPOINT" => Ok(BlobPurpose::Checkpoint),
        "RESOURCE_UPLOAD_CHUNK" => Ok(BlobPurpose::ResourceUploadChunk),
        "RICH_PRESENTATION" => Ok(BlobPurpose::RichPresentation),
        other => Err(StoreError::Invalid(format!("unknown blob purpose {other}"))),
    }
}

fn blob_associated_data(
    workspace_id: &str,
    purpose: &str,
    digest: &str,
    size_bytes: u64,
    media_type: &str,
) -> Vec<u8> {
    format!("litecowork-blob-v1\0{workspace_id}\0{purpose}\0{digest}\0{size_bytes}\0{media_type}")
        .into_bytes()
}

fn read_envelope_key_version(envelope: &[u8]) -> Result<u32, StoreError> {
    if envelope.len() < BLOB_HEADER_LEN + TAG_LEN || &envelope[..4] != BLOB_ENVELOPE_MAGIC {
        return Err(StoreError::Integrity(
            "a blob envelope is truncated or unknown".to_owned(),
        ));
    }
    let version = u32::from_be_bytes(
        envelope[4..8]
            .try_into()
            .map_err(|_| StoreError::Integrity("a blob key version is malformed".to_owned()))?,
    );
    if version == 0 {
        return Err(StoreError::Integrity(
            "a blob key version must be nonzero".to_owned(),
        ));
    }
    Ok(version)
}

fn derive_key_references(
    workspace_id: &str,
    blobs: &[BackupBlobDescriptor],
) -> Vec<BackupKeyReference> {
    let scope_digest = hex_encode(&sha256(workspace_id.as_bytes()));
    let mut references: BTreeSet<(String, u32)> = BTreeSet::new();
    for blob in blobs {
        references.insert((blob.purpose.clone(), blob.key_version));
    }
    references
        .into_iter()
        .map(|(purpose, key_version)| BackupKeyReference {
            workspace_id: workspace_id.to_owned(),
            workspace_scope_digest: scope_digest.clone(),
            purpose,
            key_version,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Container format
// ---------------------------------------------------------------------------

/// One payload file inside the container.
///
/// The order of the files is the container order: the database snapshot first,
/// then the blobs in the manifest's order. The relative path lives in the
/// manifest, not here, so the container and the manifest cannot disagree.
struct ContainerFile {
    source: PathBuf,
}

fn staged_files(
    staging: &Path,
    manifest: &BackupArchiveManifest,
) -> Result<Vec<ContainerFile>, StoreError> {
    let mut files = vec![ContainerFile {
        source: staging.join(DATABASE_FILE_NAME),
    }];
    for blob in &manifest.blobs {
        files.push(ContainerFile {
            source: staging.join(&blob.relative_path),
        });
    }
    Ok(files)
}

/// Computes the manifest's self-binding authentication value.
///
/// The value binds the manifest content to itself. It is computed over the
/// manifest with the authentication field emptied, so it can be embedded in
/// the manifest without being circular.
fn manifest_authentication(manifest: &BackupArchiveManifest) -> Result<String, StoreError> {
    let mut without = manifest.clone();
    without.manifest_authentication = String::new();
    Ok(digest_bytes(&canonical_json(&without)?))
}

/// Writes the encrypted container.
fn write_container(
    archive_path: &Path,
    passphrase: &str,
    iterations: u32,
    manifest_bytes: &[u8],
    files: &[ContainerFile],
) -> Result<u64, StoreError> {
    if manifest_bytes.len() as u64 > BACKUP_MAX_MANIFEST_BYTES {
        return Err(StoreError::Invalid(
            "the backup manifest is larger than the contract allows".to_owned(),
        ));
    }
    let mut salt = [0_u8; 16];
    getrandom::fill(&mut salt).map_err(|error| StoreError::Blob(error.to_string()))?;
    let mut manifest_nonce = [0_u8; NONCE_LEN];
    getrandom::fill(&mut manifest_nonce).map_err(|error| StoreError::Blob(error.to_string()))?;
    let key = derive_container_key(passphrase, &salt, iterations)?;

    let chunk_plan = plan_chunks(files)?;
    let header = build_header(
        iterations,
        &salt,
        &manifest_nonce,
        files.len() as u32,
        manifest_bytes.len() as u32,
    );
    let directory = build_directory(&chunk_plan);
    let aad_prefix = [header.as_slice(), directory.as_slice()].concat();

    let manifest_ciphertext = encrypt_chunk(
        &key,
        &manifest_nonce,
        &aad_prefix,
        b"manifest",
        0,
        manifest_bytes,
    )?;

    if let Some(parent) = archive_path.parent() {
        ensure_private_directory(parent)?;
    }
    let temporary = archive_path.with_extension("lcbbackup.partial");
    let mut file = fs::File::create(&temporary)
        .map_err(|error| StoreError::Io(format!("could not create the backup archive: {error}")))?;
    file.write_all(&header)
        .and_then(|()| file.write_all(&directory))
        .and_then(|()| file.write_all(&manifest_ciphertext))
        .map_err(|error| StoreError::Io(format!("could not write the backup archive: {error}")))?;

    let mut chunk_index: u32 = 0;
    for (file_index, container_file) in files.iter().enumerate() {
        for chunk in 0..chunk_plan[file_index].len() {
            let plaintext = read_chunk(&container_file.source, chunk)?;
            let mut nonce = [0_u8; NONCE_LEN];
            getrandom::fill(&mut nonce).map_err(|error| StoreError::Blob(error.to_string()))?;
            let ciphertext =
                encrypt_chunk(&key, &nonce, &aad_prefix, b"chunk", chunk_index, &plaintext)?;
            file.write_all(&nonce)
                .and_then(|()| file.write_all(&ciphertext))
                .map_err(|error| {
                    StoreError::Io(format!("could not write the backup archive: {error}"))
                })?;
            chunk_index += 1;
        }
    }
    file.sync_all()
        .map_err(|error| StoreError::Io(format!("could not flush the backup archive: {error}")))?;
    drop(file);
    fs::rename(&temporary, archive_path).map_err(|error| {
        StoreError::Io(format!("could not publish the backup archive: {error}"))
    })?;
    file_size(archive_path)
}

/// Plans the chunk layout of every payload file.
fn plan_chunks(files: &[ContainerFile]) -> Result<Vec<Vec<u32>>, StoreError> {
    let mut plan = Vec::with_capacity(files.len());
    let mut total: u64 = 0;
    for container_file in files {
        let size = file_size(&container_file.source)?;
        let count = if size == 0 {
            1_u64
        } else {
            size.div_ceil(CHUNK_SIZE as u64)
        };
        let mut chunks = Vec::with_capacity(count as usize);
        for index in 0..count {
            let offset = index * CHUNK_SIZE as u64;
            let remaining = size.saturating_sub(offset);
            // Each chunk stores its own nonce next to its ciphertext.
            let length =
                remaining.min(CHUNK_SIZE as u64) as u32 + TAG_LEN as u32 + NONCE_LEN as u32;
            chunks.push(length);
        }
        total += count;
        if total > u64::from(BACKUP_MAX_PAYLOAD_CHUNKS) {
            return Err(StoreError::Invalid(
                "the backup payload exceeds the contract chunk limit".to_owned(),
            ));
        }
        plan.push(chunks);
    }
    Ok(plan)
}

fn build_header(
    iterations: u32,
    salt: &[u8; 16],
    manifest_nonce: &[u8; NONCE_LEN],
    file_count: u32,
    manifest_len: u32,
) -> Vec<u8> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(BACKUP_CONTAINER_MAGIC);
    header.push(BACKUP_CONTAINER_VERSION);
    header.push(BACKUP_CONTENT_ALGORITHM_XCHACHA20POLY1305);
    header.push(BACKUP_KDF_PBKDF2_HMAC_SHA256);
    header.push(0);
    header.extend_from_slice(&iterations.to_be_bytes());
    header.extend_from_slice(salt);
    header.extend_from_slice(manifest_nonce);
    header.extend_from_slice(&file_count.to_be_bytes());
    header.extend_from_slice(&(CHUNK_SIZE as u32).to_be_bytes());
    header.extend_from_slice(&manifest_len.to_be_bytes());
    debug_assert_eq!(header.len(), HEADER_LEN);
    header
}

fn build_directory(chunk_plan: &[Vec<u32>]) -> Vec<u8> {
    let mut directory = Vec::new();
    for chunks in chunk_plan {
        directory.extend_from_slice(&(chunks.len() as u32).to_be_bytes());
        for length in chunks {
            directory.extend_from_slice(&length.to_be_bytes());
        }
    }
    directory
}

fn derive_container_key(
    passphrase: &str,
    salt: &[u8; 16],
    iterations: u32,
) -> Result<Zeroizing<[u8; 32]>, StoreError> {
    if passphrase.is_empty() {
        return Err(StoreError::Invalid(
            "a backup passphrase is required".to_owned(),
        ));
    }
    let mut key = Zeroizing::new([0_u8; 32]);
    pbkdf2_hmac_sha256(passphrase.as_bytes(), salt, iterations, key.as_mut());
    Ok(key)
}

fn encrypt_chunk(
    key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad_prefix: &[u8],
    label: &[u8],
    index: u32,
    plaintext: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| StoreError::Blob("invalid backup container key".to_owned()))?;
    let mut aad = aad_prefix.to_vec();
    aad.extend_from_slice(label);
    aad.extend_from_slice(&index.to_be_bytes());
    cipher
        .encrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| StoreError::Blob("backup chunk encryption failed".to_owned()))
}

fn read_chunk(path: &Path, chunk: usize) -> Result<Vec<u8>, StoreError> {
    use std::io::Seek;
    let mut file = fs::File::open(path)
        .map_err(|error| StoreError::Io(format!("could not read a backup payload: {error}")))?;
    let offset = chunk as u64 * CHUNK_SIZE as u64;
    file.seek(std::io::SeekFrom::Start(offset))
        .map_err(|error| StoreError::Io(format!("could not seek a backup payload: {error}")))?;
    let mut buffer = vec![0_u8; CHUNK_SIZE];
    let mut filled = 0;
    while filled < CHUNK_SIZE {
        let read = file
            .read(&mut buffer[filled..])
            .map_err(|error| StoreError::Io(format!("could not read a backup payload: {error}")))?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buffer.truncate(filled);
    Ok(buffer)
}

/// Reads and authenticates the manifest of a container.
fn read_container_manifest(
    archive_path: &Path,
    passphrase: &str,
) -> Result<BackupArchiveManifest, StoreError> {
    let (manifest, _header, _files) = read_container(archive_path, passphrase)?;
    Ok(manifest)
}

/// Verifies a container end to end without mutating anything.
fn verify_container(
    archive_path: &Path,
    passphrase: &str,
) -> Result<BackupVerification, StoreError> {
    let (manifest, _header, _files) = read_container(archive_path, passphrase)?;
    let compatibility = check_schema_compatibility(
        manifest.schema_version,
        MINIMUM_SUPPORTED_SCHEMA_VERSION,
        crate::SCHEMA_VERSION,
    );
    Ok(BackupVerification {
        backup_id: manifest.backup_id.clone(),
        workspace_id: manifest.workspace_id.clone(),
        schema_version: manifest.schema_version,
        database_digest: manifest.database_snapshot.digest.clone(),
        blob_count: manifest.blobs.len(),
        key_reference_count: manifest.key_references.len(),
        excluded_table_count: manifest.excluded_tables.len(),
        verified_at: manifest.verified_at.clone(),
        compatibility,
        integrity_digest: manifest.integrity_digest.clone(),
    })
}

/// The decoded backup container: its manifest, the authenticated archive bytes,
/// and the per-chunk plaintext payloads.
type DecodedBackupContainer = (BackupArchiveManifest, Vec<u8>, Vec<Vec<u8>>);

/// Reads a container, authenticates every chunk and re-computes the digests.
fn read_container(
    archive_path: &Path,
    passphrase: &str,
) -> Result<DecodedBackupContainer, StoreError> {
    read_container_with_key_deriver(archive_path, passphrase, derive_container_key)
}

fn read_container_with_key_deriver(
    archive_path: &Path,
    passphrase: &str,
    derive_key: impl FnOnce(&str, &[u8; 16], u32) -> Result<Zeroizing<[u8; 32]>, StoreError>,
) -> Result<DecodedBackupContainer, StoreError> {
    let bytes = fs::read(archive_path)
        .map_err(|error| StoreError::Io(format!("could not read the backup archive: {error}")))?;
    if bytes.len() < HEADER_LEN {
        return Err(StoreError::Integrity(
            "the backup archive is truncated".to_owned(),
        ));
    }
    if &bytes[..6] != BACKUP_CONTAINER_MAGIC {
        return Err(StoreError::Integrity(
            "the file is not a LiteCowork backup archive".to_owned(),
        ));
    }
    if bytes[6] != BACKUP_CONTAINER_VERSION {
        return Err(StoreError::UnsupportedSchema(i64::from(bytes[6])));
    }
    if bytes[7] != BACKUP_CONTENT_ALGORITHM_XCHACHA20POLY1305
        || bytes[8] != BACKUP_KDF_PBKDF2_HMAC_SHA256
    {
        return Err(StoreError::Integrity(
            "the backup archive uses an unsupported container algorithm".to_owned(),
        ));
    }
    // Validate the attacker-controlled KDF cost before deriving any key.
    let iterations = parse_container_kdf_iterations(&bytes[..HEADER_LEN])?;
    let mut salt = [0_u8; 16];
    salt.copy_from_slice(&bytes[14..30]);
    let mut manifest_nonce = [0_u8; NONCE_LEN];
    manifest_nonce.copy_from_slice(&bytes[30..54]);
    let file_count = u32::from_be_bytes(
        bytes[54..58]
            .try_into()
            .map_err(|_| StoreError::Integrity("the backup header is malformed".to_owned()))?,
    );
    let chunk_size = u32::from_be_bytes(
        bytes[58..62]
            .try_into()
            .map_err(|_| StoreError::Integrity("the backup header is malformed".to_owned()))?,
    );
    let manifest_len = u32::from_be_bytes(
        bytes[62..66]
            .try_into()
            .map_err(|_| StoreError::Integrity("the backup header is malformed".to_owned()))?,
    );
    if chunk_size as usize != CHUNK_SIZE {
        return Err(StoreError::Integrity(
            "the backup archive uses an unsupported chunk size".to_owned(),
        ));
    }
    if u64::from(manifest_len) > BACKUP_MAX_MANIFEST_BYTES {
        return Err(StoreError::Integrity(
            "the backup manifest is larger than the contract allows".to_owned(),
        ));
    }
    if file_count == 0 || file_count > BACKUP_MAX_PAYLOAD_CHUNKS {
        return Err(StoreError::Integrity(
            "the backup archive declares an invalid file count".to_owned(),
        ));
    }

    let header = bytes[..HEADER_LEN].to_vec();
    let mut offset = HEADER_LEN;
    let mut chunk_plan: Vec<Vec<u32>> = Vec::with_capacity(file_count as usize);
    for _ in 0..file_count {
        if bytes.len() < offset + 4 {
            return Err(StoreError::Integrity(
                "the backup chunk directory is truncated".to_owned(),
            ));
        }
        let count = u32::from_be_bytes(bytes[offset..offset + 4].try_into().map_err(|_| {
            StoreError::Integrity("the backup chunk directory is malformed".to_owned())
        })?);
        offset += 4;
        if count == 0 || count > BACKUP_MAX_PAYLOAD_CHUNKS {
            return Err(StoreError::Integrity(
                "the backup chunk directory is malformed".to_owned(),
            ));
        }
        let mut chunks = Vec::with_capacity(count as usize);
        for _ in 0..count {
            if bytes.len() < offset + 4 {
                return Err(StoreError::Integrity(
                    "the backup chunk directory is truncated".to_owned(),
                ));
            }
            let length =
                u32::from_be_bytes(bytes[offset..offset + 4].try_into().map_err(|_| {
                    StoreError::Integrity("the backup chunk directory is malformed".to_owned())
                })?);
            offset += 4;
            if u64::from(length) > BACKUP_MAX_CHUNK_BYTES + TAG_LEN as u64 + NONCE_LEN as u64 {
                return Err(StoreError::Integrity(
                    "the backup chunk directory is malformed".to_owned(),
                ));
            }
            chunks.push(length);
        }
        chunk_plan.push(chunks);
    }
    let directory = bytes[HEADER_LEN..offset].to_vec();

    let key = derive_key(passphrase, &salt, iterations)?;
    let cipher = XChaCha20Poly1305::new_from_slice(key.as_ref())
        .map_err(|_| StoreError::Blob("invalid backup container key".to_owned()))?;

    let manifest_ciphertext_len = manifest_len as usize + TAG_LEN;
    if bytes.len() < offset + manifest_ciphertext_len {
        return Err(StoreError::Integrity(
            "the backup archive is truncated".to_owned(),
        ));
    }
    let mut manifest_aad = header.clone();
    manifest_aad.extend_from_slice(&directory);
    manifest_aad.extend_from_slice(b"manifest");
    manifest_aad.extend_from_slice(&0_u32.to_be_bytes());
    let manifest_plaintext = cipher
        .decrypt(
            XNonce::from_slice(&manifest_nonce),
            Payload {
                msg: &bytes[offset..offset + manifest_ciphertext_len],
                aad: &manifest_aad,
            },
        )
        .map_err(|_| {
            StoreError::Integrity(
                "the backup manifest failed authentication; the archive is corrupt or the passphrase is wrong"
                    .to_owned(),
            )
        })?;
    offset += manifest_ciphertext_len;

    let manifest: BackupArchiveManifest = serde_json::from_slice(&manifest_plaintext)
        .map_err(|_| StoreError::Integrity("the backup manifest is malformed".to_owned()))?;
    if manifest.format_version != u32::from(BACKUP_CONTAINER_VERSION) {
        return Err(StoreError::UnsupportedSchema(i64::from(
            manifest.format_version,
        )));
    }
    if manifest_authentication(&manifest)? != manifest.manifest_authentication {
        return Err(StoreError::Integrity(
            "the backup manifest failed its own authentication binding".to_owned(),
        ));
    }

    let aad_prefix = [header.as_slice(), directory.as_slice()].concat();
    let mut global_index: u32 = 0;
    let mut files: Vec<Vec<u8>> = Vec::with_capacity(chunk_plan.len());
    for chunks in &chunk_plan {
        let mut file_bytes = Vec::new();
        for length in chunks {
            let length = *length as usize;
            if bytes.len() < offset + length {
                return Err(StoreError::Integrity(
                    "the backup archive is truncated".to_owned(),
                ));
            }
            let mut nonce = [0_u8; NONCE_LEN];
            nonce.copy_from_slice(&bytes[offset..offset + NONCE_LEN]);
            let mut chunk_aad = aad_prefix.clone();
            chunk_aad.extend_from_slice(b"chunk");
            chunk_aad.extend_from_slice(&global_index.to_be_bytes());
            let plaintext = cipher
                .decrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: &bytes[offset + NONCE_LEN..offset + length],
                        aad: &chunk_aad,
                    },
                )
                .map_err(|_| {
                    StoreError::Integrity(
                        "a backup payload failed authentication; the archive is corrupt or the passphrase is wrong"
                            .to_owned(),
                    )
                })?;
            file_bytes.extend_from_slice(&plaintext);
            offset += length;
            global_index += 1;
        }
        files.push(file_bytes);
    }
    if offset != bytes.len() {
        return Err(StoreError::Integrity(
            "the backup archive carries unexpected trailing bytes".to_owned(),
        ));
    }

    if files.len() != manifest.blobs.len() + 1 {
        return Err(StoreError::Integrity(
            "the backup archive does not match its manifest".to_owned(),
        ));
    }
    if digest_bytes(&files[0]) != manifest.database_snapshot.digest
        || files[0].len() as u64 != manifest.database_snapshot.size_bytes
    {
        return Err(StoreError::Integrity(
            "the backup database snapshot does not match its manifest digest".to_owned(),
        ));
    }
    for (index, blob) in manifest.blobs.iter().enumerate() {
        let payload = &files[index + 1];
        if digest_bytes(payload) != blob.envelope_digest || payload.len() as u64 != blob.size_bytes
        {
            return Err(StoreError::Integrity(format!(
                "the backup blob {} does not match its manifest digest",
                blob.relative_path
            )));
        }
    }
    let integrity_payload = backup_integrity_payload(
        manifest.schema_version,
        &manifest.database_snapshot,
        &manifest.blobs,
        &manifest.key_references,
        &manifest.event_cursors,
    );
    if digest_bytes(&canonical_json(&integrity_payload)?) != manifest.integrity_digest {
        return Err(StoreError::Integrity(
            "the backup manifest integrity digest does not match its contents".to_owned(),
        ));
    }

    Ok((manifest, header, files))
}

fn kdf_iterations_are_supported(iterations: u32) -> bool {
    (BACKUP_KDF_MINIMUM_ITERATIONS..=BACKUP_KDF_MAXIMUM_ITERATIONS).contains(&iterations)
}

fn parse_container_kdf_iterations(header: &[u8]) -> Result<u32, StoreError> {
    if header.len() < 14 {
        return Err(StoreError::Integrity(
            "the backup header is malformed".to_owned(),
        ));
    }
    let iterations = u32::from_be_bytes(
        header[10..14]
            .try_into()
            .map_err(|_| StoreError::Integrity("the backup header is malformed".to_owned()))?,
    );
    if !(BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS..=BACKUP_KDF_MAXIMUM_ITERATIONS).contains(&iterations)
    {
        return Err(StoreError::Integrity(
            "the backup archive uses an unsupported key derivation work factor".to_owned(),
        ));
    }
    Ok(iterations)
}

/// Writes the decrypted container payload into the staging directory.
fn extract_container(
    archive_path: &Path,
    passphrase: &str,
    staging: &Path,
    manifest: &BackupArchiveManifest,
) -> Result<(), StoreError> {
    let (read_manifest, _header, files) = read_container(archive_path, passphrase)?;
    if read_manifest.backup_id != manifest.backup_id {
        return Err(StoreError::Integrity(
            "the backup archive does not match the expected manifest".to_owned(),
        ));
    }
    let snapshot_path = staging.join(DATABASE_FILE_NAME);
    fs::write(&snapshot_path, &files[0])
        .map_err(|error| StoreError::Io(format!("could not stage the snapshot: {error}")))?;
    for (index, blob) in manifest.blobs.iter().enumerate() {
        let target = staging.join(&blob.relative_path);
        if let Some(parent) = target.parent() {
            ensure_private_directory(parent)?;
        }
        fs::write(&target, &files[index + 1])
            .map_err(|error| StoreError::Io(format!("could not stage a blob envelope: {error}")))?;
    }
    Ok(())
}

/// Re-verifies the staged snapshot before it replaces the destination.
fn verify_restored_snapshot(
    snapshot_path: &Path,
    manifest: &BackupArchiveManifest,
) -> Result<(), StoreError> {
    let connection = open_database(snapshot_path)?;
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_database_error)?;
    if version != manifest.schema_version {
        return Err(StoreError::CorruptSchema(format!(
            "the restored snapshot declares schema version {version} but the manifest declares {}",
            manifest.schema_version
        )));
    }
    let compatibility = check_schema_compatibility(
        version,
        MINIMUM_SUPPORTED_SCHEMA_VERSION,
        crate::SCHEMA_VERSION,
    );
    if !compatibility.is_compatible() {
        return Err(StoreError::UnsupportedSchema(version));
    }
    assert_snapshot_is_valid(&connection)?;
    Ok(())
}

/// Revokes every restored capability grant and fences the restored runtimes.
fn revoke_live_authority(snapshot_path: &Path) -> Result<u64, StoreError> {
    let connection = open_database(snapshot_path)?;
    let mut revoked = 0_u64;
    if table_exists(&connection, "capability_grants")? {
        revoked = connection
            .execute(
                "UPDATE capability_grants SET status = 'REVOKED' WHERE status = 'ACTIVE'",
                [],
            )
            .map_err(map_database_error)? as u64;
    }
    if table_exists(&connection, "runtime_incarnations")? {
        connection
            .execute(
                "UPDATE runtime_incarnations SET recovery_state = 'STOPPED', stopped_at = COALESCE(stopped_at, strftime('%Y-%m-%dT%H:%M:%fZ','now')) WHERE recovery_state <> 'STOPPED'",
                [],
            )
            .map_err(map_database_error)?;
    }
    if table_exists(&connection, "runtimes")? {
        connection
            .execute(
                "UPDATE runtimes SET current_incarnation_id = NULL, availability = 'OFFLINE'",
                [],
            )
            .map_err(map_database_error)?;
    }
    Ok(revoked)
}

/// Proves that every restored blob still decrypts with the referenced key.
fn verify_restored_blobs(
    keys: &dyn WorkspaceBlobKeyProvider,
    staging: &Path,
    manifest: &BackupArchiveManifest,
) -> Result<(), StoreError> {
    for blob in &manifest.blobs {
        let path = staging.join(&blob.relative_path);
        let envelope = fs::read(&path)
            .map_err(|error| StoreError::Io(format!("could not read a restored blob: {error}")))?;
        let key_version = read_envelope_key_version(&envelope)?;
        if key_version != blob.key_version {
            return Err(StoreError::Integrity(format!(
                "the restored blob {} changed its key version",
                blob.relative_path
            )));
        }
        let purpose = purpose_to_blob_purpose(&blob.purpose)?;
        let key = keys
            .key_by_version(&manifest.workspace_id, purpose, blob.key_version)
            .map_err(|_| {
                StoreError::Blob(format!(
                    "the encryption key for {} version {} is unavailable; the backup cannot be restored",
                    blob.purpose, blob.key_version
                ))
            })?;
        if envelope.len() < BLOB_HEADER_LEN + TAG_LEN {
            return Err(StoreError::Integrity(
                "a restored blob envelope is truncated".to_owned(),
            ));
        }
        let nonce = XNonce::from_slice(&envelope[8..BLOB_HEADER_LEN]);
        let cipher = XChaCha20Poly1305::new_from_slice(key.bytes.as_ref())
            .map_err(|_| StoreError::Blob("invalid workspace encryption key".to_owned()))?;
        let aad = blob_associated_data(
            &manifest.workspace_id,
            &blob.purpose,
            &blob.blob_digest,
            blob.plaintext_size_bytes,
            &blob.media_type,
        );
        match cipher.decrypt(
            nonce,
            Payload {
                msg: &envelope[BLOB_HEADER_LEN..],
                aad: &aad,
            },
        ) {
            Ok(plaintext) => {
                if digest_bytes(&plaintext) != blob.blob_digest
                    || plaintext.len() as u64 != blob.plaintext_size_bytes
                {
                    return Err(StoreError::Integrity(format!(
                        "the restored blob {} does not match its recorded digest",
                        blob.relative_path
                    )));
                }
            }
            Err(_) => {
                return Err(StoreError::Integrity(format!(
                    "the restored blob {} failed authentication",
                    blob.relative_path
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Manifest persistence
// ---------------------------------------------------------------------------

fn record_manifest_row(
    database_path: &Path,
    manifest: &BackupArchiveManifest,
    now: &str,
) -> Result<(), StoreError> {
    let connection = open_database(database_path)?;
    if !table_exists(&connection, "workspace_backup_manifests")? {
        return Err(StoreError::Invalid(
            "the installed schema has no workspace backup manifest table".to_owned(),
        ));
    }
    let blob_manifest = serde_json::to_value(&manifest.blobs).map_err(|error| {
        StoreError::Invalid(format!("could not encode the blob manifest: {error}"))
    })?;
    let blob_manifest_digest = digest_bytes(&canonical_json(&blob_manifest)?);
    let database_snapshot_ref =
        serde_json::to_value(&manifest.database_snapshot).map_err(|error| {
            StoreError::Invalid(format!("could not encode the snapshot reference: {error}"))
        })?;
    let encryption_key_ref = serde_json::to_value(&manifest.key_references).map_err(|error| {
        StoreError::Invalid(format!("could not encode the key reference: {error}"))
    })?;
    let event_cursors = serde_json::to_value(&manifest.event_cursors).map_err(|error| {
        StoreError::Invalid(format!("could not encode the event cursors: {error}"))
    })?;
    connection
        .execute(
            "INSERT INTO workspace_backup_manifests (backup_id, workspace_id, schema_version, event_cursors_json, blob_manifest_ref_json, blob_manifest_digest, database_snapshot_ref_json, encryption_key_ref, integrity_digest, manifest_authentication, created_at, verified_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                manifest.backup_id,
                manifest.workspace_id,
                manifest.schema_version,
                event_cursors.to_string(),
                blob_manifest.to_string(),
                blob_manifest_digest,
                database_snapshot_ref.to_string(),
                encryption_key_ref.to_string(),
                manifest.integrity_digest,
                manifest.manifest_authentication,
                manifest.created_at,
                if now.is_empty() { manifest.verified_at.clone() } else { now.to_owned() },
            ],
        )
        .map_err(map_database_error)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn open_database(path: &Path) -> Result<Connection, StoreError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(map_database_error)?;
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(map_database_error)?;
    Ok(connection)
}

fn ensure_private_directory(path: &Path) -> Result<(), StoreError> {
    if path.exists() {
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| StoreError::Io(format!("could not inspect a directory: {error}")))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(StoreError::Io(
                "the backup path must be a real directory".to_owned(),
            ));
        }
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(path).map_err(|error| {
            StoreError::Io(format!("could not create a private directory: {error}"))
        })?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path)
        .map_err(|error| StoreError::Io(format!("could not create a directory: {error}")))?;
    Ok(())
}

fn remove_directory_if_present(path: &Path) -> Result<(), StoreError> {
    if !path.exists() {
        return Ok(());
    }
    fs::remove_dir_all(path)
        .map_err(|error| StoreError::Io(format!("could not remove a directory: {error}")))
}

fn ensure_destination_is_available(destination: &Path) -> Result<(), StoreError> {
    if !destination.exists() {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(destination)
        .map_err(|error| StoreError::Io(format!("could not inspect the destination: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(StoreError::Invalid(
            "the restore destination must be a real directory".to_owned(),
        ));
    }
    let mut entries = fs::read_dir(destination)
        .map_err(|error| StoreError::Io(format!("could not read the destination: {error}")))?;
    if entries.next().is_some() {
        return Err(StoreError::Invalid(
            "the restore destination is not empty; restore only targets a fresh installation"
                .to_owned(),
        ));
    }
    Ok(())
}

fn ensure_runtime_is_not_running(lock_path: &Path) -> Result<(), StoreError> {
    if !lock_path.exists() {
        return Ok(());
    }
    let file = fs::File::open(lock_path)
        .map_err(|error| StoreError::Io(format!("could not open the Runtime lock: {error}")))?;
    match file.try_lock_exclusive() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(())
        }
        Err(_) => Err(StoreError::Busy),
    }
}

fn file_size(path: &Path) -> Result<u64, StoreError> {
    let metadata = fs::metadata(path)
        .map_err(|error| StoreError::Io(format!("could not inspect a file: {error}")))?;
    Ok(metadata.len())
}

fn file_digest(path: &Path) -> Result<String, StoreError> {
    let mut file = fs::File::open(path)
        .map_err(|error| StoreError::Io(format!("could not read a file: {error}")))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| StoreError::Io(format!("could not read a file: {error}")))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("sha256:{}", hex_encode(&hasher.finalize())))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{}", hex_encode(&sha256(bytes)))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn canonical_json<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
    let value = serde_json::to_value(value)
        .map_err(|error| StoreError::Invalid(format!("value is not valid JSON: {error}")))?;
    serde_json_canonicalizer::to_vec(&value)
        .map_err(|error| StoreError::Invalid(format!("value is not canonical JSON: {error}")))
}

fn escape_identifier(value: &str) -> String {
    value.replace('"', "\"\"")
}

fn validate_backup_id(backup_id: &str) -> Result<(), StoreError> {
    if backup_id.is_empty() || backup_id.len() > 64 {
        return Err(StoreError::Invalid(
            "a backup identifier must be 1..=64 characters".to_owned(),
        ));
    }
    if !backup_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(StoreError::Invalid(
            "a backup identifier may only contain letters, digits, '-', '_' and '.'".to_owned(),
        ));
    }
    Ok(())
}

fn sanitize_path_segment(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn map_database_error(error: rusqlite::Error) -> StoreError {
    if let rusqlite::Error::SqliteFailure(code, _) = &error {
        match code.code {
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                return StoreError::Busy;
            }
            rusqlite::ErrorCode::DiskFull => {
                return StoreError::Io("database disk is full".to_owned());
            }
            _ => {}
        }
    }
    StoreError::Database(error.to_string())
}

/// PBKDF2-HMAC-SHA256 (RFC 8018) over the supplied password and salt.
fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, output: &mut [u8]) {
    type HmacSha256 = Hmac<Sha256>;
    let mut block_index: u32 = 1;
    let mut offset = 0_usize;
    while offset < output.len() {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(password)
            .expect("HMAC accepts a key of any length");
        mac.update(salt);
        mac.update(&block_index.to_be_bytes());
        let mut previous = mac.finalize().into_bytes();
        let mut accumulator = previous;
        for _ in 1..iterations {
            let mut mac = <HmacSha256 as Mac>::new_from_slice(password)
                .expect("HMAC accepts a key of any length");
            mac.update(&previous);
            previous = mac.finalize().into_bytes();
            for (target, byte) in accumulator.iter_mut().zip(previous.iter()) {
                *target ^= byte;
            }
        }
        let take = std::cmp::min(32, output.len() - offset);
        output[offset..offset + take].copy_from_slice(&accumulator[..take]);
        offset += take;
        block_index += 1;
    }
}

include!("../backup_tests.rs");
