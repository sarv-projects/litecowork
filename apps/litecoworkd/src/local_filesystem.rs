//! Native local filesystem primitives used by WorkspaceRoot providers.
//!
//! The current Tauri-only selection operation calls this module after a native folder
//! chooser, and the private IPC path never enters WebView state. The selected path remains
//! untrusted input; the returned handle and identity are required before a root is stored.
//! A path string alone is never a root grant.

use std::fmt;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Component;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use storage_core::LocalFileIdentityBindingRecord;
use storage_sqlite::RuntimeOsPrincipalIdentity;

pub(crate) trait RuntimeIdentityKey {
    fn keyed_pseudonym(&self, namespace: &str, material: &[u8]) -> String;
}

impl RuntimeIdentityKey for RuntimeOsPrincipalIdentity {
    fn keyed_pseudonym(&self, namespace: &str, material: &[u8]) -> String {
        RuntimeOsPrincipalIdentity::keyed_pseudonym(self, namespace, material)
    }
}

impl<T: RuntimeIdentityKey + ?Sized> RuntimeIdentityKey for std::sync::Arc<T> {
    fn keyed_pseudonym(&self, namespace: &str, material: &[u8]) -> String {
        self.as_ref().keyed_pseudonym(namespace, material)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const MAX_SELECTION_PATH_BYTES: usize = 32 * 1024;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const DIRECTORY_TYPE_MASK: u32 = 0o170000;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const DIRECTORY_TYPE: u32 = 0o040000;
#[cfg(target_os = "linux")]
// The compatibility collector retains one O_PATH descriptor per file and remains capped.
const MAX_RETAINED_SCAN_ENTRIES: usize = 64;
#[cfg(any(target_os = "linux", target_os = "windows"))]
// Streaming traversal keeps one directory stream and one directory handle per level.
// A hard depth limit bounds both descriptor use and recursive stack depth.
const MAX_SCAN_DEPTH: usize = 64;
#[cfg(any(target_os = "linux", target_os = "windows"))]
// Server-owned ceiling for streaming callers. Individual routes may choose lower limits,
// but no caller can turn a metadata traversal into an unbounded directory walk.
const MAX_SCAN_ENTRIES: usize = 10_000;
#[cfg(any(target_os = "linux", target_os = "windows"))]
const MAX_SCAN_LOCATOR_BYTES: usize = 16 * 1024 * 1024;

// Windows entries marked as reparse points (symlinks, junctions, mount points, and other
// providers) are never eligible for traversal. Live Windows traversal is implemented
// via handle-relative `NtCreateFile(RootDirectory + OBJ_DONT_REPARSE)` inside
// `windows-local-security` and enforces this invariant without path-replacement races.
#[cfg(any(target_os = "windows", test))]
const WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

#[cfg(any(target_os = "windows", test))]
fn windows_directory_entry_is_traversable(file_attributes: u32) -> bool {
    const DIRECTORY: u32 = 0x0000_0010;
    file_attributes & DIRECTORY != 0 && file_attributes & WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NativeDirectoryIdentity {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Unix {
        filesystem_instance_id: u64,
        file_id: u64,
        platform_kind: &'static str,
    },
    #[cfg(target_os = "windows")]
    Windows {
        volume_serial_number: u64,
        file_id: [u8; 16],
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct RawDirectoryIdentity {
    native: NativeDirectoryIdentity,
}

impl RawDirectoryIdentity {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    const fn unix(filesystem_instance_id: u64, file_id: u64, platform_kind: &'static str) -> Self {
        Self {
            native: NativeDirectoryIdentity::Unix {
                filesystem_instance_id,
                file_id,
                platform_kind,
            },
        }
    }

    #[cfg(target_os = "windows")]
    fn windows(identity: windows_local_security::DirectoryIdentity) -> Self {
        Self {
            native: NativeDirectoryIdentity::Windows {
                volume_serial_number: identity.volume_serial_number(),
                file_id: identity.file_id(),
            },
        }
    }

    fn platform_kind(&self) -> &'static str {
        match self.native {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            NativeDirectoryIdentity::Unix { platform_kind, .. } => platform_kind,
            #[cfg(target_os = "windows")]
            NativeDirectoryIdentity::Windows { .. } => "WINDOWS_VOLUME_FILE_ID_128",
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    const fn unix_ids(&self) -> (u64, u64) {
        match self.native {
            NativeDirectoryIdentity::Unix {
                filesystem_instance_id,
                file_id,
                ..
            } => (filesystem_instance_id, file_id),
        }
    }

    pub(crate) fn matches_binding(&self, binding: &LocalFileIdentityBindingRecord) -> bool {
        match self.native {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            NativeDirectoryIdentity::Unix {
                filesystem_instance_id,
                file_id,
                platform_kind,
            } => {
                binding.raw_filesystem_instance_id == filesystem_instance_id.to_string()
                    && binding.raw_volume_id.is_none()
                    && binding.raw_file_id == file_id.to_string()
                    && binding.raw_generation.is_none()
                    && binding.platform_kind == platform_kind
            }
            #[cfg(target_os = "windows")]
            NativeDirectoryIdentity::Windows {
                volume_serial_number,
                file_id,
            } => {
                binding.raw_filesystem_instance_id == format!("{volume_serial_number:016x}")
                    && binding.raw_volume_id.is_none()
                    && binding.raw_file_id == hex::encode(file_id)
                    && binding.raw_generation.is_none()
                    && binding.platform_kind == self.platform_kind()
            }
        }
    }

    pub(crate) fn keyed_projection(
        &self,
        runtime_identity: &impl RuntimeIdentityKey,
    ) -> (String, serde_json::Value) {
        let (filesystem_bytes, file_bytes): ([u8; 8], Vec<u8>) = match self.native {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            NativeDirectoryIdentity::Unix {
                filesystem_instance_id,
                file_id,
                ..
            } => (
                filesystem_instance_id.to_be_bytes(),
                file_id.to_be_bytes().to_vec(),
            ),
            #[cfg(target_os = "windows")]
            NativeDirectoryIdentity::Windows {
                volume_serial_number,
                file_id,
            } => (volume_serial_number.to_be_bytes(), file_id.to_vec()),
        };
        let mut file_material = Vec::with_capacity(filesystem_bytes.len() + file_bytes.len());
        file_material.extend_from_slice(&filesystem_bytes);
        file_material.extend_from_slice(&file_bytes);
        let digest = format!(
            "sha256:{}",
            runtime_identity.keyed_pseudonym(
                "litecowork.local-filesystem.workspace-root.v1",
                &file_material,
            )
        );
        let filesystem_pseudonym = runtime_identity.keyed_pseudonym(
            "litecowork.local-filesystem.filesystem.v1",
            &filesystem_bytes,
        );
        let file_pseudonym =
            runtime_identity.keyed_pseudonym("litecowork.local-filesystem.file.v1", &file_material);
        let identity = serde_json::json!({
            "filesystem_instance_id": format!("sha256:{filesystem_pseudonym}"),
            "volume_id": null,
            "file_id": format!("sha256:{file_pseudonym}"),
            "generation": null,
            "platform_kind": self.platform_kind(),
        });
        (digest, identity)
    }

    pub(crate) fn binding_record(
        &self,
        location_id: String,
        runtime_id: String,
        runtime_incarnation_id: String,
        observed_at: String,
    ) -> LocalFileIdentityBindingRecord {
        let (raw_filesystem_instance_id, raw_file_id) = match self.native {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            NativeDirectoryIdentity::Unix {
                filesystem_instance_id,
                file_id,
                ..
            } => (filesystem_instance_id.to_string(), file_id.to_string()),
            #[cfg(target_os = "windows")]
            NativeDirectoryIdentity::Windows {
                volume_serial_number,
                file_id,
            } => (format!("{volume_serial_number:016x}"), hex::encode(file_id)),
        };
        LocalFileIdentityBindingRecord {
            location_id,
            runtime_id,
            runtime_incarnation_id,
            raw_filesystem_instance_id,
            raw_volume_id: None,
            raw_file_id,
            raw_generation: None,
            platform_kind: self.platform_kind().to_owned(),
            observed_at,
        }
    }
}

/// An open, verified directory selection. It is not serializable and its Debug output
/// intentionally reveals neither the locator nor operating-system identity.
pub(crate) struct OpenedDirectorySelection {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    handle: rustix::fd::OwnedFd,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    canonical_path: PathBuf,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    private_locator: String,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    display_name: String,
    #[cfg(target_os = "windows")]
    handle: windows_local_security::VerifiedDirectory,
    #[cfg(target_os = "windows")]
    canonical_path: PathBuf,
    #[cfg(target_os = "windows")]
    private_locator: String,
    #[cfg(target_os = "windows")]
    display_name: String,
    identity: RawDirectoryIdentity,
}

impl fmt::Debug for OpenedDirectorySelection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenedDirectorySelection")
            .field("display_name", &"<private>")
            .field("identity", &"<private>")
            .field("private_locator", &"<private>")
            .finish_non_exhaustive()
    }
}

impl OpenedDirectorySelection {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn private_locator(&self) -> &str {
        &self.private_locator
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn display_name(&self) -> &str {
        &self.display_name
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn private_locator(&self) -> &str {
        &self.private_locator
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn display_name(&self) -> &str {
        &self.display_name
    }

    pub(crate) const fn identity(&self) -> RawDirectoryIdentity {
        self.identity
    }

    /// Transfers the already-opened directory handle to a confined file-write caller.
    ///
    /// Callers must have identity-checked this selection against the durable
    /// WorkspaceRoot binding before transfer. The constructor that accepts the handle
    /// refuses non-directory descriptors; this method never reopens by path.
    #[cfg(target_os = "linux")]
    pub(crate) fn into_linux_directory_fd(self) -> rustix::fd::OwnedFd {
        self.handle
    }

    /// Transfers the already-opened no-reparse directory handle to a confined
    /// file-write caller after the Runtime identity check.
    #[cfg(target_os = "windows")]
    pub(crate) fn into_windows_verified_directory(
        self,
    ) -> windows_local_security::VerifiedDirectory {
        self.handle
    }

    /// Reopens the exact private locator without following path-component symlinks and
    /// compares it with the retained handle. Each call detects replacement at that
    /// identity checkpoint; it does not establish identity after process restart.
    pub(crate) fn revalidate(&self) -> Result<(), LocalDirectoryError> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.revalidate_with_cancel(|| false)
        }
        #[cfg(target_os = "windows")]
        {
            self.handle
                .revalidate_path(&self.canonical_path)
                .map_err(|_| LocalDirectoryError::IdentityChanged)?;
            if RawDirectoryIdentity::windows(self.handle.identity()) != self.identity {
                return Err(LocalDirectoryError::IdentityChanged);
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Err(LocalDirectoryError::UnsupportedPlatform)
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn revalidate_with_cancel<C>(
        &self,
        mut is_cancelled: C,
    ) -> Result<(), LocalDirectoryError>
    where
        C: FnMut() -> bool,
    {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let reopened = open_absolute_directory_without_symlinks_with_cancel(
                &self.canonical_path,
                &mut is_cancelled,
            )?;
            let current = rustix::fs::fstat(&reopened)
                .map_err(|_| map_failed_directory_io(&mut is_cancelled))?;
            let retained = rustix::fs::fstat(&self.handle)
                .map_err(|_| map_failed_directory_io(&mut is_cancelled))?;
            check_directory_reopen_deadline(&mut is_cancelled)?;
            if current.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
                || current.st_dev != retained.st_dev
                || current.st_ino != retained.st_ino
            {
                return Err(LocalDirectoryError::IdentityChanged);
            }
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LocalDirectoryError {
    // Keep the fail-closed error for targets without qualified native handle identity.
    #[allow(dead_code)]
    UnsupportedPlatform,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    InvalidSelection,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    NotDirectory,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    OpenFailed,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    ScanDeadlineExceeded,
    #[allow(dead_code)]
    IdentityChanged,
}

impl fmt::Display for LocalDirectoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::UnsupportedPlatform => "persistent folder access is unsupported on this platform",
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            Self::InvalidSelection => "selected folder is invalid",
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            Self::NotDirectory => "selected item is not a folder",
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            Self::OpenFailed => "selected folder could not be opened safely",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::ScanDeadlineExceeded => "folder scan deadline elapsed during identity checking",
            Self::IdentityChanged => "selected folder no longer matches its opened identity",
        })
    }
}

impl std::error::Error for LocalDirectoryError {}

/// Opens a native folder selection and captures its identity from the opened handle.
///
/// On Unix, every resolved path component is opened relative to the previous directory
/// handle with `O_NOFOLLOW | O_DIRECTORY`. The final open handle stays alive in the
/// returned value. Other platforms fail closed until their native identity and handle
/// implementations are qualified.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn open_selected_directory(
    selected_path: &Path,
) -> Result<OpenedDirectorySelection, LocalDirectoryError> {
    validate_selection_path(selected_path)?;
    let selected_metadata =
        std::fs::symlink_metadata(selected_path).map_err(|_| LocalDirectoryError::OpenFailed)?;
    if selected_metadata.file_type().is_symlink() {
        return Err(LocalDirectoryError::InvalidSelection);
    }
    if !selected_metadata.is_dir() {
        return Err(LocalDirectoryError::NotDirectory);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // Open the selected spelling before canonicalizing it. Canonicalization follows
        // symlinks, so doing it first would erase evidence of an intermediate symlink
        // before the no-follow component walk gets a chance to reject it.
        let handle = open_absolute_directory_without_symlinks(selected_path)?;
        let metadata = rustix::fs::fstat(&handle).map_err(|_| LocalDirectoryError::OpenFailed)?;
        if metadata.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE {
            return Err(LocalDirectoryError::NotDirectory);
        }
        let canonical_path = selected_path
            .canonicalize()
            .map_err(|_| LocalDirectoryError::OpenFailed)?;
        validate_selection_path(&canonical_path)?;
        let canonical_handle = open_absolute_directory_without_symlinks(&canonical_path)?;
        let canonical_metadata =
            rustix::fs::fstat(&canonical_handle).map_err(|_| LocalDirectoryError::OpenFailed)?;
        if metadata.st_dev != canonical_metadata.st_dev
            || metadata.st_ino != canonical_metadata.st_ino
        {
            return Err(LocalDirectoryError::IdentityChanged);
        }
        let display_name = canonical_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Filesystem root".to_owned());
        if display_name.chars().any(char::is_control) || display_name.len() > 255 {
            return Err(LocalDirectoryError::InvalidSelection);
        }
        let encoded_path = URL_SAFE_NO_PAD.encode(path_bytes(&canonical_path)?);
        let private_locator = format!("unix-path-b64:{encoded_path}");
        Ok(OpenedDirectorySelection {
            handle,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            canonical_path,
            private_locator,
            display_name,
            identity: RawDirectoryIdentity::unix(
                metadata.st_dev as u64,
                metadata.st_ino as u64,
                if cfg!(target_os = "macos") {
                    "MACOS_DEVICE_INODE"
                } else {
                    "LINUX_DEVICE_INODE"
                },
            ),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err(LocalDirectoryError::UnsupportedPlatform)
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn open_selected_directory(
    selected_path: &Path,
) -> Result<OpenedDirectorySelection, LocalDirectoryError> {
    let handle = windows_local_security::open_directory_path_without_reparse(selected_path)
        .map_err(|_| LocalDirectoryError::OpenFailed)?;
    let canonical_path = selected_path.to_path_buf();
    let wide: Vec<u16> = canonical_path.as_os_str().encode_wide().collect();
    validate_windows_path_units(&wide)?;
    let display_name = canonical_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Filesystem root".to_owned());
    validate_display_name(&display_name)?;
    let path_bytes = utf16le_bytes(&wide);
    let private_locator = format!(
        "windows-path-u16le-b64:{}",
        URL_SAFE_NO_PAD.encode(path_bytes)
    );
    handle
        .revalidate_path(&canonical_path)
        .map_err(|_| LocalDirectoryError::IdentityChanged)?;
    let identity = RawDirectoryIdentity::windows(handle.identity());
    Ok(OpenedDirectorySelection {
        handle,
        canonical_path,
        private_locator,
        display_name,
        identity,
    })
}

/// Reopens a persisted Runtime-local locator without canonicalizing or following any
/// component. The returned handle is not trusted until its raw and keyed identity match
/// the prior bindings and Resource identity.
pub(crate) fn reopen_saved_directory(
    private_locator: &str,
    display_name: &str,
) -> Result<OpenedDirectorySelection, LocalDirectoryError> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        reopen_saved_directory_with_cancel(private_locator, display_name, || false)
    }
    #[cfg(target_os = "windows")]
    {
        let encoded = private_locator
            .strip_prefix("windows-path-u16le-b64:")
            .ok_or(LocalDirectoryError::InvalidSelection)?;
        if encoded.is_empty() || encoded.len() > 45_056 {
            return Err(LocalDirectoryError::InvalidSelection);
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded.as_bytes())
            .map_err(|_| LocalDirectoryError::InvalidSelection)?;
        if bytes.is_empty()
            || bytes.len() > 33_792
            || bytes.len() % 2 != 0
            || URL_SAFE_NO_PAD.encode(&bytes) != encoded
        {
            return Err(LocalDirectoryError::InvalidSelection);
        }
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect();
        validate_windows_path_units(&units)?;
        let path_string =
            String::from_utf16(&units).map_err(|_| LocalDirectoryError::InvalidSelection)?;
        let path = PathBuf::from(path_string);
        validate_display_name(display_name)?;
        let handle = windows_local_security::open_directory_path_without_reparse(&path)
            .map_err(|_| LocalDirectoryError::OpenFailed)?;
        handle
            .revalidate_path(&path)
            .map_err(|_| LocalDirectoryError::IdentityChanged)?;
        let identity = RawDirectoryIdentity::windows(handle.identity());
        Ok(OpenedDirectorySelection {
            handle,
            canonical_path: path,
            private_locator: private_locator.to_owned(),
            display_name: display_name.to_owned(),
            identity,
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (private_locator, display_name);
        Err(LocalDirectoryError::UnsupportedPlatform)
    }
}

/// Longest decoded workspace-root locator path accepted, mirroring the storage bound.
const MAX_DECODED_LOCATOR_PATH_BYTES: usize = 32 * 1024;

/// Decodes a WorkspaceRoot private locator into the absolute path it names.
///
/// A locator is opaque by design: `unix-path-b64:` carries the base64url (no padding)
/// bytes of an absolute Unix path and `windows-path-u16le-b64:` carries the UTF-16LE code
/// units of a drive-rooted Windows path. This function never guesses. An unknown scheme, a
/// non-canonical encoding, an oversized value, an embedded NUL or a relative path is
/// refused as `None`, so a caller must refuse the operation rather than fall back to an
/// unrelated directory.
///
/// The decoded path is what the user selected when the root was added. Callers that spawn
/// a process in it still own their own authorization decision.
pub(crate) fn decode_workspace_root_locator_path(private_locator: &str) -> Option<PathBuf> {
    const MAX_ENCODED_BYTES: usize = 44 * 1024;

    if let Some(encoded) = private_locator.strip_prefix("unix-path-b64:") {
        if encoded.is_empty() || encoded.len() > MAX_ENCODED_BYTES {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(encoded.as_bytes()).ok()?;
        if bytes.is_empty()
            || bytes.len() > MAX_DECODED_LOCATOR_PATH_BYTES
            || bytes.contains(&0)
            || URL_SAFE_NO_PAD.encode(&bytes) != encoded
        {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
            return path.is_absolute().then_some(path);
        }
        #[cfg(not(unix))]
        {
            let _ = bytes;
            return None;
        }
    }

    if let Some(encoded) = private_locator.strip_prefix("windows-path-u16le-b64:") {
        if encoded.is_empty() || encoded.len() > MAX_ENCODED_BYTES {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(encoded.as_bytes()).ok()?;
        if bytes.is_empty() || bytes.len() > MAX_DECODED_LOCATOR_PATH_BYTES || bytes.len() % 2 != 0
        {
            return None;
        }
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect::<Vec<_>>();
        if units.contains(&0) {
            return None;
        }
        let text = String::from_utf16(&units).ok()?;
        if text.encode_utf16().collect::<Vec<_>>() != units {
            return None;
        }
        let path = PathBuf::from(text);
        if !path.is_absolute() {
            return None;
        }
        return Some(path);
    }

    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn reopen_saved_directory_with_cancel<C>(
    private_locator: &str,
    display_name: &str,
    mut is_cancelled: C,
) -> Result<OpenedDirectorySelection, LocalDirectoryError>
where
    C: FnMut() -> bool,
{
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        check_directory_reopen_deadline(&mut is_cancelled)?;
        let encoded = private_locator
            .strip_prefix("unix-path-b64:")
            .ok_or(LocalDirectoryError::InvalidSelection)?;
        if encoded.is_empty() || encoded.len() > 44 * 1024 {
            return Err(LocalDirectoryError::InvalidSelection);
        }
        let path_bytes = URL_SAFE_NO_PAD
            .decode(encoded.as_bytes())
            .map_err(|_| LocalDirectoryError::InvalidSelection)?;
        if path_bytes.is_empty()
            || path_bytes.len() > MAX_SELECTION_PATH_BYTES
            || path_bytes.contains(&0)
            || URL_SAFE_NO_PAD.encode(&path_bytes) != encoded
        {
            return Err(LocalDirectoryError::InvalidSelection);
        }
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(path_bytes));
        validate_selection_path(&path)?;
        let handle =
            open_absolute_directory_without_symlinks_with_cancel(&path, &mut is_cancelled)?;
        check_directory_reopen_deadline(&mut is_cancelled)?;
        let metadata =
            rustix::fs::fstat(&handle).map_err(|_| map_failed_directory_io(&mut is_cancelled))?;
        if metadata.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE {
            return Err(LocalDirectoryError::NotDirectory);
        }
        if display_name.trim().is_empty()
            || display_name.chars().any(char::is_control)
            || display_name.len() > 255
        {
            return Err(LocalDirectoryError::InvalidSelection);
        }
        Ok(OpenedDirectorySelection {
            handle,
            canonical_path: path,
            private_locator: private_locator.to_owned(),
            display_name: display_name.to_owned(),
            identity: RawDirectoryIdentity::unix(
                metadata.st_dev as u64,
                metadata.st_ino as u64,
                if cfg!(target_os = "macos") {
                    "MACOS_DEVICE_INODE"
                } else {
                    "LINUX_DEVICE_INODE"
                },
            ),
        })
    }
}

#[cfg(target_os = "windows")]
fn validate_windows_path_units(units: &[u16]) -> Result<(), LocalDirectoryError> {
    if units.is_empty()
        || units.len() > 16_896
        || units.contains(&0)
        || String::from_utf16(units).is_err()
    {
        return Err(LocalDirectoryError::InvalidSelection);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn utf16le_bytes(units: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(target_os = "windows")]
fn validate_display_name(display_name: &str) -> Result<(), LocalDirectoryError> {
    if display_name.trim().is_empty()
        || display_name.chars().any(char::is_control)
        || display_name.len() > 255
    {
        return Err(LocalDirectoryError::InvalidSelection);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn validate_selection_path(path: &Path) -> Result<(), LocalDirectoryError> {
    if !path.is_absolute()
        || path.as_os_str().is_empty()
        || path.as_os_str().len() > MAX_SELECTION_PATH_BYTES
        || path.components().any(|component| {
            matches!(
                component,
                Component::CurDir | Component::ParentDir | Component::Prefix(_)
            )
        })
    {
        return Err(LocalDirectoryError::InvalidSelection);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_absolute_directory_without_symlinks(
    path: &Path,
) -> Result<rustix::fd::OwnedFd, LocalDirectoryError> {
    open_absolute_directory_without_symlinks_with_cancel(path, &mut || false)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_absolute_directory_without_symlinks_with_cancel(
    path: &Path,
    is_cancelled: &mut impl FnMut() -> bool,
) -> Result<rustix::fd::OwnedFd, LocalDirectoryError> {
    use rustix::fs::{Mode, OFlags, open, openat};

    check_directory_reopen_deadline(is_cancelled)?;
    let mut current = open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| map_failed_directory_io(is_cancelled))?;
    let mut saw_component = false;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                // A saved path may have many components. Check between each no-follow
                // open so an expired scan never walks the rest of the path unbounded.
                check_directory_reopen_deadline(is_cancelled)?;
                let next = openat(
                    &current,
                    name,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )
                .map_err(|_| map_failed_directory_io(is_cancelled))?;
                current = next;
                saw_component = true;
            }
            _ => return Err(LocalDirectoryError::InvalidSelection),
        }
    }
    check_directory_reopen_deadline(is_cancelled)?;
    if !saw_component {
        return Err(LocalDirectoryError::InvalidSelection);
    }
    Ok(current)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_directory_reopen_deadline(
    is_cancelled: &mut impl FnMut() -> bool,
) -> Result<(), LocalDirectoryError> {
    if is_cancelled() {
        Err(LocalDirectoryError::ScanDeadlineExceeded)
    } else {
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn map_failed_directory_io(is_cancelled: &mut impl FnMut() -> bool) -> LocalDirectoryError {
    if is_cancelled() {
        LocalDirectoryError::ScanDeadlineExceeded
    } else {
        LocalDirectoryError::OpenFailed
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn path_bytes(path: &Path) -> Result<&[u8], LocalDirectoryError> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct RawLocalFileIdentity {
    device_id: u64,
    file_id: u64,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl RawLocalFileIdentity {
    pub(crate) const fn device_id(&self) -> u64 {
        self.device_id
    }

    pub(crate) const fn file_id(&self) -> u64 {
        self.file_id
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct RawLocalFileIdentity {
    volume_serial_number: u64,
    file_id: [u8; 16],
}

#[cfg(target_os = "windows")]
impl RawLocalFileIdentity {
    pub(crate) const fn volume_serial_number(&self) -> u64 {
        self.volume_serial_number
    }

    pub(crate) const fn file_id(&self) -> [u8; 16] {
        self.file_id
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg_attr(
    all(not(test), target_os = "macos"),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
pub(crate) struct LocalFileScanEntry {
    relative_locator: Vec<u8>,
    display_basename: String,
    identity: RawLocalFileIdentity,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mount_id: u64,
    size_bytes: u64,
    modified_at: Option<String>,
    #[cfg(target_os = "linux")]
    file_handle: rustix::fd::OwnedFd,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl LocalFileScanEntry {
    pub(crate) fn relative_locator(&self) -> &[u8] {
        &self.relative_locator
    }

    pub(crate) fn display_basename(&self) -> &str {
        &self.display_basename
    }

    pub(crate) const fn identity(&self) -> RawLocalFileIdentity {
        self.identity
    }

    pub(crate) const fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub(crate) fn modified_at(&self) -> Option<&str> {
        self.modified_at.as_deref()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl fmt::Debug for LocalFileScanEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalFileScanEntry")
            .field("relative_locator", &"<private>")
            .field("display_basename", &"<private>")
            .field("identity", &"<private>")
            .field("size_bytes", &self.size_bytes)
            .finish()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg_attr(
    all(not(test), target_os = "macos"),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
pub(crate) struct LocalFileScanLimits {
    max_depth: usize,
    max_entries: usize,
    max_locator_bytes: usize,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg_attr(
    all(not(test), target_os = "macos"),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
impl LocalFileScanLimits {
    pub(crate) const fn new(
        max_depth: usize,
        max_entries: usize,
        max_locator_bytes: usize,
    ) -> Self {
        Self {
            max_depth,
            max_entries,
            max_locator_bytes,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg_attr(
    all(not(test), target_os = "macos"),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LocalFileScanError {
    InvalidLimits,
    Cancelled,
    RootChanged,
    OpenFailed,
    EntryChanged,
    MountBoundary,
    MountIdentityUnavailable,
    ReadFailed,
    BudgetExceeded,
    #[cfg(target_os = "macos")]
    UnsupportedPlatform,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg_attr(
    all(not(test), target_os = "macos"),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct LocalFileScanSummary {
    pub(crate) entries_visited: usize,
    pub(crate) files_visited: usize,
}

#[cfg(target_os = "linux")]
fn file_metadata_open_flags() -> rustix::fs::OFlags {
    rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC | rustix::fs::OFlags::NOFOLLOW
}

/// Enumerates regular files using only handles opened relative to the selected root.
/// This compatibility collector retains each file handle and is therefore capped at 64.
#[cfg(target_os = "linux")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
pub(crate) fn scan_regular_files(
    selection: &OpenedDirectorySelection,
    limits: LocalFileScanLimits,
) -> Result<Vec<LocalFileScanEntry>, LocalFileScanError> {
    if limits.max_entries > MAX_RETAINED_SCAN_ENTRIES {
        return Err(LocalFileScanError::InvalidLimits);
    }
    let mut entries = Vec::new();
    scan_regular_files_inner(
        selection,
        limits,
        &mut || false,
        &mut |_| {},
        &mut || {},
        &mut |entry| {
            entries.push(entry);
            Ok(())
        },
    )?;
    Ok(entries)
}

/// Visits regular files without retaining prior file handles. The visitor receives one
/// pinned metadata entry at a time; its descriptor is dropped before the next regular
/// file is opened. Directory handles/streams are retained only along the active path,
/// whose depth is hard-capped at 64. The cancellation callback is checked between every
/// directory entry; cancellation and every other error return `Err`, so callers cannot
/// mistake an incomplete pass for completion. `Ok` means traversal completed, but does
/// not promise an atomic tree snapshot and must not alone be used to infer absence.
///
/// `read_bounded_file` remains the content path and enforces its caller-provided
/// per-file byte limit. This metadata traversal independently enforces server-capped
/// entry, depth, aggregate-locator-byte, and cancellation budgets. The visitor may have
/// received positive entries before a later error; callers must stage side effects until
/// this function returns `Ok` and still must not infer absence from the pass.
#[cfg(target_os = "linux")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "streaming scanner awaits the durable WorldIndexer integration"
    )
)]
pub(crate) fn visit_regular_files<F, C>(
    selection: &OpenedDirectorySelection,
    limits: LocalFileScanLimits,
    is_cancelled: C,
    visitor: F,
) -> Result<LocalFileScanSummary, LocalFileScanError>
where
    F: FnMut(&LocalFileScanEntry) -> Result<(), LocalFileScanError>,
    C: FnMut() -> bool,
{
    visit_regular_files_with_progress(selection, limits, is_cancelled, visitor, |_| {})
}

include!("local_filesystem_parts/part01.rs");
include!("local_filesystem_parts/part02.rs");
