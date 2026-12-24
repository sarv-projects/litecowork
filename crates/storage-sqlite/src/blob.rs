use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
#[cfg(any(not(unix), test))]
use std::fs;
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use storage_core::{BlobPurpose, BlobRef, BlobStore, StoreError};
#[cfg(not(unix))]
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const BLOB_HEADER: &[u8; 4] = b"LCB1";
const NONCE_LEN: usize = 24;
const HEADER_LEN: usize = BLOB_HEADER.len() + 4 + NONCE_LEN;
#[cfg(test)]
const MEDIA_TYPE: &str = "application/octet-stream";
#[cfg(unix)]
type DirectorySync = dyn Fn(&File) -> Result<(), StoreError> + Send + Sync;

pub struct WorkspaceBlobKey {
    pub version: u32,
    pub bytes: Zeroizing<[u8; 32]>,
}

pub trait WorkspaceBlobKeyProvider: Send + Sync {
    fn current_key(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
    ) -> Result<WorkspaceBlobKey, StoreError>;

    fn key_by_version(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        version: u32,
    ) -> Result<WorkspaceBlobKey, StoreError>;
}

pub struct FileBlobStore<K> {
    root: PathBuf,
    keys: K,
    #[cfg(unix)]
    configured_root_sync_complete: std::sync::Mutex<bool>,
    #[cfg(unix)]
    directory_sync: std::sync::Arc<DirectorySync>,
    #[cfg(test)]
    test_before_blob_operation: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl<K> FileBlobStore<K> {
    pub fn new(root: impl Into<PathBuf>, keys: K) -> Self {
        Self {
            root: root.into(),
            keys,
            #[cfg(unix)]
            configured_root_sync_complete: std::sync::Mutex::new(false),
            #[cfg(unix)]
            directory_sync: std::sync::Arc::new(|directory| directory.sync_all().map_err(io_error)),
            #[cfg(test)]
            test_before_blob_operation: None,
        }
    }

    #[cfg(all(test, unix))]
    fn with_test_before_blob_operation(
        root: impl Into<PathBuf>,
        keys: K,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            root: root.into(),
            keys,
            #[cfg(unix)]
            configured_root_sync_complete: std::sync::Mutex::new(false),
            #[cfg(unix)]
            directory_sync: std::sync::Arc::new(|directory| directory.sync_all().map_err(io_error)),
            test_before_blob_operation: Some(std::sync::Arc::new(hook)),
        }
    }

    #[cfg(all(test, unix))]
    fn with_test_directory_sync(
        root: impl Into<PathBuf>,
        keys: K,
        sync: impl Fn(&File) -> Result<(), StoreError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            root: root.into(),
            keys,
            configured_root_sync_complete: std::sync::Mutex::new(false),
            directory_sync: std::sync::Arc::new(sync),
            test_before_blob_operation: None,
        }
    }

    #[cfg(test)]
    fn run_test_before_blob_operation(&self) {
        if let Some(hook) = &self.test_before_blob_operation {
            hook();
        }
    }

    #[cfg(unix)]
    fn open_blob_parent(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        create: bool,
    ) -> Result<File, StoreError> {
        self.open_blob_parent_inner(workspace_id, purpose, create)
    }

    #[cfg(unix)]
    fn open_blob_parent_inner(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        create: bool,
    ) -> Result<File, StoreError> {
        let root = if create {
            self.open_configured_blob_root_for_write()?
        } else {
            open_configured_blob_root(&self.root, false, &*self.directory_sync)?
        };
        let workspace_name = hex::encode(Sha256::digest(workspace_id.as_bytes()));
        let workspace =
            open_private_directory_child(&root, workspace_name, create, &*self.directory_sync)?;
        open_private_directory_child(
            &workspace,
            purpose.as_str().to_ascii_lowercase(),
            create,
            &*self.directory_sync,
        )
    }

    #[cfg(unix)]
    fn open_configured_blob_root_for_write(&self) -> Result<File, StoreError> {
        let mut sync_complete = self
            .configured_root_sync_complete
            .lock()
            .map_err(|_| StoreError::Io("blob root sync state is unavailable".to_owned()))?;
        if *sync_complete {
            match open_configured_blob_root(&self.root, false, &*self.directory_sync) {
                Ok(root) => return Ok(root),
                Err(StoreError::NotFound) => *sync_complete = false,
                Err(error) => return Err(error),
            }
        }
        let root = open_configured_blob_root(&self.root, true, &*self.directory_sync)?;
        *sync_complete = true;
        Ok(root)
    }

    #[cfg(unix)]
    fn sync_blob_namespace(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        opened_parent: &File,
    ) -> Result<(), StoreError> {
        self.open_blob_parent_inner(workspace_id, purpose, true)?;
        self.sync_directory(opened_parent)
    }

    #[cfg(unix)]
    fn sync_directory(&self, directory: &File) -> Result<(), StoreError> {
        (self.directory_sync)(directory)
    }

    #[cfg(any(not(unix), test))]
    fn object_path(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        digest: &str,
    ) -> Result<PathBuf, StoreError> {
        let digest_bytes = parse_digest(digest)?;
        let workspace_hash = Sha256::digest(workspace_id.as_bytes());
        let workspace_dir = self
            .root
            .join(hex::encode(workspace_hash))
            .join(purpose.as_str().to_ascii_lowercase());
        Ok(workspace_dir.join(format!("{}.blob", hex::encode(digest_bytes))))
    }
}

impl<K: WorkspaceBlobKeyProvider> BlobStore for FileBlobStore<K> {
    #[cfg(unix)]
    fn put(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<BlobRef, StoreError> {
        if workspace_id.trim().is_empty() || media_type.trim().is_empty() {
            return Err(StoreError::Invalid(
                "workspace and media type are required for blobs".to_owned(),
            ));
        }
        let blob = BlobRef {
            digest: digest(bytes),
            size_bytes: bytes.len() as u64,
            media_type: media_type.to_owned(),
        };
        let parent = match self.open_blob_parent(workspace_id, purpose, false) {
            Ok(parent) => Some(parent),
            Err(StoreError::NotFound) => None,
            Err(error) => return Err(error),
        };
        self.put_at(
            parent,
            &object_name(&blob)?,
            workspace_id,
            purpose,
            &blob,
            bytes,
        )
    }

    #[cfg(not(unix))]
    fn put(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<BlobRef, StoreError> {
        if workspace_id.trim().is_empty() || media_type.trim().is_empty() {
            return Err(StoreError::Invalid(
                "workspace and media type are required for blobs".to_owned(),
            ));
        }

        let digest = digest(bytes);
        let blob = BlobRef {
            digest,
            size_bytes: bytes.len() as u64,
            media_type: media_type.to_owned(),
        };
        let path = self.object_path(workspace_id, purpose, &blob.digest)?;
        let parent = path
            .parent()
            .ok_or_else(|| StoreError::Invalid("blob path has no parent".to_owned()))?;
        match validate_private_directory_tree(&self.root, parent) {
            Ok(()) | Err(StoreError::NotFound) => {}
            Err(error) => return Err(error),
        }
        #[cfg(test)]
        self.run_test_before_blob_operation();
        if path.exists() {
            let existing = self.get(workspace_id, purpose, &blob)?;
            if existing != bytes {
                return Err(StoreError::Integrity(
                    "existing content-addressed object differs from requested bytes".to_owned(),
                ));
            }
            return Ok(blob);
        }

        let key = self.keys.current_key(workspace_id, purpose)?;
        if key.version == 0 {
            return Err(StoreError::Blob(
                "workspace blob key version must be nonzero".to_owned(),
            ));
        }
        let mut nonce = [0_u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|error| StoreError::Blob(error.to_string()))?;
        let aad = associated_data(workspace_id, purpose, &blob);
        let cipher = XChaCha20Poly1305::new_from_slice(key.bytes.as_ref())
            .map_err(|_| StoreError::Blob("invalid workspace encryption key".to_owned()))?;
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: bytes,
                    aad: &aad,
                },
            )
            .map_err(|_| StoreError::Blob("blob encryption failed".to_owned()))?;

        let mut envelope = Vec::with_capacity(HEADER_LEN + ciphertext.len());
        envelope.extend_from_slice(BLOB_HEADER);
        envelope.extend_from_slice(&key.version.to_be_bytes());
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&ciphertext);

        ensure_private_directory_tree(&self.root, parent)?;
        let mut temp = NamedTempFile::new_in(parent).map_err(io_error)?;
        temp.write_all(&envelope).map_err(io_error)?;
        temp.as_file().sync_all().map_err(io_error)?;
        match temp.persist_noclobber(&path) {
            Ok(file) => {
                file.sync_all().map_err(io_error)?;
                sync_directory(parent)?;
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = self.get(workspace_id, purpose, &blob)?;
                if existing != bytes {
                    return Err(StoreError::Integrity(
                        "concurrent content-addressed object differs".to_owned(),
                    ));
                }
            }
            Err(error) => return Err(io_error(error.error)),
        }
        Ok(blob)
    }

    #[cfg(unix)]
    fn get(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, StoreError> {
        let parent = self.open_blob_parent(workspace_id, purpose, false)?;
        #[cfg(test)]
        self.run_test_before_blob_operation();
        read_blob_at(
            &self.keys,
            &parent,
            &object_name(blob)?,
            workspace_id,
            purpose,
            blob,
        )
    }

    #[cfg(not(unix))]
    fn get(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, StoreError> {
        let expected_digest = parse_digest(&blob.digest)?;
        let path = self.object_path(workspace_id, purpose, &blob.digest)?;
        let parent = path
            .parent()
            .ok_or_else(|| StoreError::Invalid("blob path has no parent".to_owned()))?;
        validate_private_directory_tree(&self.root, parent)?;
        #[cfg(test)]
        self.run_test_before_blob_operation();
        let path_metadata = fs::symlink_metadata(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StoreError::NotFound
            } else {
                io_error(error)
            }
        })?;
        if path_metadata.file_type().is_symlink() || !path_metadata.is_file() {
            return Err(StoreError::Integrity(
                "blob object is not a regular file".to_owned(),
            ));
        }
        let mut file = File::open(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StoreError::NotFound
            } else {
                io_error(error)
            }
        })?;
        let expected_envelope_len = blob
            .size_bytes
            .checked_add((HEADER_LEN + 16) as u64)
            .ok_or_else(|| StoreError::Integrity("blob envelope length overflowed".to_owned()))?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() || metadata.len() != expected_envelope_len {
            return Err(StoreError::Integrity(
                "blob envelope size does not match its BlobRef".to_owned(),
            ));
        }
        let allocation_len = usize::try_from(expected_envelope_len).map_err(|_| {
            StoreError::Integrity("blob envelope is too large for this Runtime".to_owned())
        })?;
        let mut envelope = vec![0_u8; allocation_len];
        file.read_exact(&mut envelope).map_err(io_error)?;
        if envelope.len() < HEADER_LEN + 16 || &envelope[..4] != BLOB_HEADER {
            return Err(StoreError::Integrity(
                "blob envelope is truncated or unknown".to_owned(),
            ));
        }

        let key_version = u32::from_be_bytes(
            envelope[4..8]
                .try_into()
                .map_err(|_| StoreError::Integrity("blob key version is malformed".to_owned()))?,
        );
        if key_version == 0 {
            return Err(StoreError::Integrity(
                "blob key version must be nonzero".to_owned(),
            ));
        }
        let nonce = XNonce::from_slice(&envelope[8..HEADER_LEN]);
        let key = self
            .keys
            .key_by_version(workspace_id, purpose, key_version)?;
        if key.version != key_version {
            return Err(StoreError::Integrity(
                "key provider returned a mismatched key version".to_owned(),
            ));
        }
        let cipher = XChaCha20Poly1305::new_from_slice(key.bytes.as_ref())
            .map_err(|_| StoreError::Blob("invalid workspace encryption key".to_owned()))?;
        let aad = associated_data(workspace_id, purpose, blob);
        let plaintext = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &envelope[HEADER_LEN..],
                    aad: &aad,
                },
            )
            .map_err(|_| StoreError::Integrity("blob authentication failed".to_owned()))?;

        if plaintext.len() as u64 != blob.size_bytes
            || Sha256::digest(&plaintext).as_slice() != expected_digest
        {
            return Err(StoreError::Integrity(
                "blob plaintext size or digest does not match its BlobRef".to_owned(),
            ));
        }
        Ok(plaintext)
    }

    #[cfg(unix)]
    fn remove(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<(), StoreError> {
        let parent = match self.open_blob_parent(workspace_id, purpose, false) {
            Ok(parent) => parent,
            Err(StoreError::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        };
        self.sync_blob_namespace(workspace_id, purpose, &parent)?;
        #[cfg(test)]
        self.run_test_before_blob_operation();
        remove_blob_at(&parent, &object_name(blob)?, &*self.directory_sync)
    }

    #[cfg(not(unix))]
    fn remove(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<(), StoreError> {
        let path = self.object_path(workspace_id, purpose, &blob.digest)?;
        let parent = path
            .parent()
            .ok_or_else(|| StoreError::Invalid("blob path has no parent".to_owned()))?;
        match validate_private_directory_tree(&self.root, parent) {
            Ok(()) => {}
            Err(StoreError::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        }
        #[cfg(test)]
        self.run_test_before_blob_operation();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(error)),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(StoreError::Integrity(
                "refusing to remove a non-regular blob object".to_owned(),
            ));
        }
        fs::remove_file(&path).map_err(io_error)?;
        sync_directory(parent)
    }

    fn resource_index_token(
        &self,
        workspace_id: &str,
        key_version: Option<u32>,
        normalized_term: &str,
    ) -> Result<(u32, String), StoreError> {
        let (version, mut tokens) =
            self.resource_index_tokens(workspace_id, key_version, &[normalized_term.to_owned()])?;
        let token = tokens
            .pop()
            .ok_or_else(|| StoreError::Integrity("Resource index token is missing".to_owned()))?;
        Ok((version, token))
    }

    fn resource_index_tokens(
        &self,
        workspace_id: &str,
        key_version: Option<u32>,
        normalized_terms: &[String],
    ) -> Result<(u32, Vec<String>), StoreError> {
        if workspace_id.trim().is_empty()
            || normalized_terms.is_empty()
            || normalized_terms
                .iter()
                .any(|term| term.is_empty() || term.len() > 512 || term.contains('\0'))
        {
            return Err(StoreError::Invalid(
                "Resource index terms are invalid".to_owned(),
            ));
        }
        let key = match key_version {
            Some(version) if version > 0 => {
                self.keys
                    .key_by_version(workspace_id, BlobPurpose::ResourceIndex, version)?
            }
            Some(_) => {
                return Err(StoreError::Invalid(
                    "Resource index key version must be nonzero".to_owned(),
                ));
            }
            None => self
                .keys
                .current_key(workspace_id, BlobPurpose::ResourceIndex)?,
        };
        if key.version == 0 {
            return Err(StoreError::Blob(
                "Resource index key version must be nonzero".to_owned(),
            ));
        }
        let hkdf =
            Hkdf::<Sha256>::new(Some(b"LiteCowork.ResourceIndex.key.v1"), key.bytes.as_ref());
        let mut mac_key = Zeroizing::new([0_u8; 32]);
        hkdf.expand(b"term-token-hmac-sha256", mac_key.as_mut())
            .map_err(|_| StoreError::Blob("Resource index key derivation failed".to_owned()))?;
        type HmacSha256 = Hmac<Sha256>;
        let mut tokens = Vec::with_capacity(normalized_terms.len());
        for term in normalized_terms {
            let mut mac = <HmacSha256 as Mac>::new_from_slice(mac_key.as_ref())
                .map_err(|_| StoreError::Blob("invalid Resource index key".to_owned()))?;
            mac.update(b"LiteCowork.ResourceIndex.term.v1\0");
            mac.update(term.as_bytes());
            tokens.push(hex::encode(mac.finalize().into_bytes()));
        }
        Ok((key.version, tokens))
    }
}

#[cfg(unix)]
impl<K: WorkspaceBlobKeyProvider> FileBlobStore<K> {
    fn put_at(
        &self,
        parent: Option<File>,
        name: &str,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
        bytes: &[u8],
    ) -> Result<BlobRef, StoreError> {
        if let Some(parent) = parent.as_ref() {
            self.sync_blob_namespace(workspace_id, purpose, parent)?;
            match read_blob_at(&self.keys, parent, name, workspace_id, purpose, blob) {
                Ok(existing) if existing == bytes => return Ok(blob.clone()),
                Ok(_) => {
                    return Err(StoreError::Integrity(
                        "existing content-addressed object differs from requested bytes".to_owned(),
                    ));
                }
                Err(StoreError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }

        let key = self.keys.current_key(workspace_id, purpose)?;
        if key.version == 0 {
            return Err(StoreError::Blob(
                "workspace blob key version must be nonzero".to_owned(),
            ));
        }
        let mut nonce = [0_u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|error| StoreError::Blob(error.to_string()))?;
        let aad = associated_data(workspace_id, purpose, blob);
        let cipher = XChaCha20Poly1305::new_from_slice(key.bytes.as_ref())
            .map_err(|_| StoreError::Blob("invalid workspace encryption key".to_owned()))?;
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: bytes,
                    aad: &aad,
                },
            )
            .map_err(|_| StoreError::Blob("blob encryption failed".to_owned()))?;

        let mut envelope = Vec::with_capacity(HEADER_LEN + ciphertext.len());
        envelope.extend_from_slice(BLOB_HEADER);
        envelope.extend_from_slice(&key.version.to_be_bytes());
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&ciphertext);

        let parent = match parent {
            Some(parent) => parent,
            None => self.open_blob_parent(workspace_id, purpose, true)?,
        };
        #[cfg(test)]
        self.run_test_before_blob_operation();
        let (temporary_name, mut temporary_file) = create_temporary_blob_at(&parent)?;
        let _temporary_entry = TemporaryBlobEntry {
            parent: &parent,
            name: temporary_name.clone(),
        };
        temporary_file.write_all(&envelope).map_err(io_error)?;
        temporary_file.sync_all().map_err(io_error)?;
        match rustix::fs::linkat(
            &parent,
            temporary_name.as_str(),
            &parent,
            name,
            rustix::fs::AtFlags::empty(),
        ) {
            Ok(()) => {}
            Err(error) if error == rustix::io::Errno::EXIST => {
                let existing =
                    read_blob_at(&self.keys, &parent, name, workspace_id, purpose, blob)?;
                if existing != bytes {
                    return Err(StoreError::Integrity(
                        "concurrent content-addressed object differs".to_owned(),
                    ));
                }
                self.sync_directory(&parent)?;
                return Ok(blob.clone());
            }
            Err(error) => return Err(io_error(error.into())),
        }
        drop(temporary_file);
        let published = read_blob_at(&self.keys, &parent, name, workspace_id, purpose, blob)?;
        if published != bytes {
            return Err(StoreError::Integrity(
                "published content-addressed object differs from requested bytes".to_owned(),
            ));
        }
        match rustix::fs::unlinkat(
            &parent,
            temporary_name.as_str(),
            rustix::fs::AtFlags::empty(),
        ) {
            Ok(()) => {}
            Err(error) if error == rustix::io::Errno::NOENT => {}
            Err(error) => return Err(io_error(error.into())),
        }
        self.sync_directory(&parent)?;
        Ok(blob.clone())
    }
}

#[cfg(unix)]
fn object_name(blob: &BlobRef) -> Result<String, StoreError> {
    Ok(format!("{}.blob", hex::encode(parse_digest(&blob.digest)?)))
}

#[cfg(unix)]
fn open_configured_blob_root(
    path: &Path,
    create: bool,
    sync_directory: &DirectorySync,
) -> Result<File, StoreError> {
    use std::ffi::OsStr;
    use std::path::Component;

    let mut directory = if path.is_absolute() {
        File::open("/").map_err(io_error)?
    } else {
        File::open(".").map_err(io_error)?
    };
    for component in path.components() {
        match component {
            Component::Prefix(_) => {
                return Err(StoreError::Invalid(
                    "blob root path contains an unsupported prefix".to_owned(),
                ));
            }
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                directory = open_directory_child(
                    &directory,
                    OsStr::new(".."),
                    false,
                    false,
                    sync_directory,
                )?;
            }
            Component::Normal(name) => {
                directory = open_directory_child(&directory, name, create, false, sync_directory)?;
            }
        }
    }
    validate_open_directory(&directory, true)?;
    Ok(directory)
}

#[cfg(unix)]
fn open_private_directory_child(
    parent: &File,
    name: impl AsRef<std::ffi::OsStr>,
    create: bool,
    sync_directory: &DirectorySync,
) -> Result<File, StoreError> {
    open_directory_child(parent, name.as_ref(), create, true, sync_directory)
}

#[cfg(unix)]
fn open_directory_child(
    parent: &File,
    name: &std::ffi::OsStr,
    create: bool,
    require_private: bool,
    sync_directory: &DirectorySync,
) -> Result<File, StoreError> {
    use rustix::fs::{Mode, OFlags, openat};

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let opened = match openat(parent, name, flags, Mode::empty()) {
        Ok(opened) => {
            if create {
                sync_directory(parent)?;
            }
            opened
        }
        Err(error) if error == rustix::io::Errno::NOENT && create => {
            match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
                Ok(()) => {}
                Err(error) if error == rustix::io::Errno::EXIST => {}
                Err(error) => return Err(io_error(error.into())),
            }
            sync_directory(parent)?;
            openat(parent, name, flags, Mode::empty()).map_err(|error| {
                if error == rustix::io::Errno::NOENT {
                    StoreError::NotFound
                } else {
                    io_error(error.into())
                }
            })?
        }
        Err(error) if error == rustix::io::Errno::NOENT => return Err(StoreError::NotFound),
        Err(error) => return Err(io_error(error.into())),
    };
    let directory = File::from(opened);
    validate_open_directory(&directory, require_private)?;
    Ok(directory)
}

#[cfg(unix)]
fn validate_open_directory(directory: &File, require_private: bool) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = directory.metadata().map_err(io_error)?;
    if !metadata.is_dir() {
        return Err(StoreError::Io(
            "blob workspace path must be a real directory".to_owned(),
        ));
    }
    if require_private && metadata.permissions().mode() & 0o077 != 0 {
        return Err(StoreError::Io(
            "blob directory grants group or other access".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn create_temporary_blob_at(parent: &File) -> Result<(String, File), StoreError> {
    use rustix::fs::{Mode, OFlags, openat};

    for _ in 0..8 {
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(|error| StoreError::Blob(error.to_string()))?;
        let name = format!(".{}.tmp", hex::encode(random));
        match openat(
            parent,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_raw_mode(0o600),
        ) {
            Ok(file) => return Ok((name, File::from(file))),
            Err(error) if error == rustix::io::Errno::EXIST => continue,
            Err(error) => return Err(io_error(error.into())),
        }
    }
    Err(StoreError::Blob(
        "could not allocate a unique temporary blob name".to_owned(),
    ))
}

#[cfg(unix)]
struct TemporaryBlobEntry<'a> {
    parent: &'a File,
    name: String,
}

#[cfg(unix)]
impl Drop for TemporaryBlobEntry<'_> {
    fn drop(&mut self) {
        let _ = rustix::fs::unlinkat(
            self.parent,
            self.name.as_str(),
            rustix::fs::AtFlags::empty(),
        );
    }
}

#[cfg(unix)]
fn read_blob_at<K: WorkspaceBlobKeyProvider>(
    keys: &K,
    parent: &File,
    name: &str,
    workspace_id: &str,
    purpose: BlobPurpose,
    blob: &BlobRef,
) -> Result<Vec<u8>, StoreError> {
    use rustix::fs::{OFlags, openat};

    let expected_digest = parse_digest(&blob.digest)?;
    let opened = openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    )
    .map_err(|error| {
        if error == rustix::io::Errno::NOENT {
            StoreError::NotFound
        } else if error == rustix::io::Errno::LOOP || error == rustix::io::Errno::NOTDIR {
            StoreError::Integrity("blob object is not a regular file".to_owned())
        } else {
            io_error(error.into())
        }
    })?;
    let mut file = File::from(opened);
    let expected_envelope_len = blob
        .size_bytes
        .checked_add((HEADER_LEN + 16) as u64)
        .ok_or_else(|| StoreError::Integrity("blob envelope length overflowed".to_owned()))?;
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() || metadata.len() != expected_envelope_len {
        return Err(StoreError::Integrity(
            "blob envelope size does not match its BlobRef".to_owned(),
        ));
    }
    let allocation_len = usize::try_from(expected_envelope_len).map_err(|_| {
        StoreError::Integrity("blob envelope is too large for this Runtime".to_owned())
    })?;
    let mut envelope = vec![0_u8; allocation_len];
    file.read_exact(&mut envelope).map_err(io_error)?;
    if envelope.len() < HEADER_LEN + 16 || &envelope[..4] != BLOB_HEADER {
        return Err(StoreError::Integrity(
            "blob envelope is truncated or unknown".to_owned(),
        ));
    }

    let key_version = u32::from_be_bytes(
        envelope[4..8]
            .try_into()
            .map_err(|_| StoreError::Integrity("blob key version is malformed".to_owned()))?,
    );
    if key_version == 0 {
        return Err(StoreError::Integrity(
            "blob key version must be nonzero".to_owned(),
        ));
    }
    let nonce = XNonce::from_slice(&envelope[8..HEADER_LEN]);
    let key = keys.key_by_version(workspace_id, purpose, key_version)?;
    if key.version != key_version {
        return Err(StoreError::Integrity(
            "key provider returned a mismatched key version".to_owned(),
        ));
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key.bytes.as_ref())
        .map_err(|_| StoreError::Blob("invalid workspace encryption key".to_owned()))?;
    let aad = associated_data(workspace_id, purpose, blob);
    let plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: &envelope[HEADER_LEN..],
                aad: &aad,
            },
        )
        .map_err(|_| StoreError::Integrity("blob authentication failed".to_owned()))?;

    if plaintext.len() as u64 != blob.size_bytes
        || Sha256::digest(&plaintext).as_slice() != expected_digest
    {
        return Err(StoreError::Integrity(
            "blob plaintext size or digest does not match its BlobRef".to_owned(),
        ));
    }
    Ok(plaintext)
}

#[cfg(unix)]
fn remove_blob_at(
    parent: &File,
    name: &str,
    sync_directory: &DirectorySync,
) -> Result<(), StoreError> {
    use rustix::fs::{OFlags, openat};

    let opened = match openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    ) {
        Ok(opened) => opened,
        Err(error) if error == rustix::io::Errno::NOENT => return sync_directory(parent),
        Err(error) if error == rustix::io::Errno::LOOP || error == rustix::io::Errno::NOTDIR => {
            return Err(StoreError::Integrity(
                "refusing to remove a non-regular blob object".to_owned(),
            ));
        }
        Err(error) => return Err(io_error(error.into())),
    };
    let file = File::from(opened);
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(StoreError::Integrity(
            "refusing to remove a non-regular blob object".to_owned(),
        ));
    }
    drop(file);
    match rustix::fs::unlinkat(parent, name, rustix::fs::AtFlags::empty()) {
        Ok(()) => sync_directory(parent),
        Err(error) if error == rustix::io::Errno::NOENT => sync_directory(parent),
        Err(error) => Err(io_error(error.into())),
    }
}

fn associated_data(workspace_id: &str, purpose: BlobPurpose, blob: &BlobRef) -> Vec<u8> {
    format!(
        "litecowork-blob-v1\0{workspace_id}\0{}\0{}\0{}\0{}",
        purpose.as_str(),
        blob.digest,
        blob.size_bytes,
        blob.media_type
    )
    .into_bytes()
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn parse_digest(digest: &str) -> Result<[u8; 32], StoreError> {
    let Some(hex_digest) = digest.strip_prefix("sha256:") else {
        return Err(StoreError::Invalid("BlobRef must use SHA-256".to_owned()));
    };
    let decoded = hex::decode(hex_digest).map_err(|_| {
        StoreError::Invalid("BlobRef digest is not lowercase hexadecimal".to_owned())
    })?;
    if hex_digest.len() != 64
        || hex_digest != hex_digest.to_ascii_lowercase()
        || decoded.len() != 32
    {
        return Err(StoreError::Invalid(
            "BlobRef has an invalid SHA-256 digest".to_owned(),
        ));
    }
    decoded
        .try_into()
        .map_err(|_| StoreError::Invalid("BlobRef digest has an invalid size".to_owned()))
}

#[cfg(not(unix))]
fn ensure_private_directory(path: &Path) -> Result<(), StoreError> {
    match validate_private_directory(path) {
        Ok(()) => return Ok(()),
        Err(StoreError::NotFound) => {}
        Err(error) => return Err(error),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(path).map_err(io_error)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path).map_err(io_error)?;

    validate_private_directory(path)
}

#[cfg(not(unix))]
fn ensure_private_directory_tree(root: &Path, target: &Path) -> Result<(), StoreError> {
    let relative = target.strip_prefix(root).map_err(|_| {
        StoreError::Invalid("blob directory is outside the configured root".to_owned())
    })?;
    ensure_private_directory(root)?;

    let mut current = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(StoreError::Invalid(
                "blob directory path is not normalized beneath its root".to_owned(),
            ));
        };
        current.push(name);
        ensure_private_directory(&current)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn validate_private_directory_tree(root: &Path, target: &Path) -> Result<(), StoreError> {
    let relative = target.strip_prefix(root).map_err(|_| {
        StoreError::Invalid("blob directory is outside the configured root".to_owned())
    })?;
    validate_private_directory(root)?;

    let mut current = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(StoreError::Invalid(
                "blob directory path is not normalized beneath its root".to_owned(),
            ));
        };
        current.push(name);
        validate_private_directory(&current)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn validate_private_directory(path: &Path) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            StoreError::NotFound
        } else {
            io_error(error)
        }
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(StoreError::Io(
            "blob workspace path must be a real directory".to_owned(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(StoreError::Io(
                "blob directory grants group or other access".to_owned(),
            ));
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn sync_directory(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(io_error)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn io_error(error: std::io::Error) -> StoreError {
    StoreError::Io(error.to_string())
}

include!("blob_tests.rs");
