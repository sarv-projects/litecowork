#![allow(unsafe_code)]

#[cfg(windows)]
pub mod appcontainer;

#[cfg(windows)]
pub use appcontainer::{
    AppContainerProcess, AppContainerProfile, delete_appcontainer_profile,
    grant_appcontainer_directory_access, grant_appcontainer_directory_read_execute,
    spawn_zero_capability_appcontainer, spawn_zero_capability_appcontainer_piped,
};

#[cfg(any(windows, test))]
use std::io;
#[cfg(any(windows, test))]
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
#[cfg_attr(
    not(windows),
    expect(
        dead_code,
        reason = "the Job Object helpers are compiled on every platform so their polling logic stays type-checked; only the Windows-gated tests and the Windows process path call them"
    )
)]
fn wait_until_job_empty<F>(
    timeout: Duration,
    poll_interval: Duration,
    mut active_process_count: F,
) -> io::Result<()>
where
    F: FnMut() -> io::Result<u32>,
{
    if poll_interval.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "job polling interval must be positive",
        ));
    }
    let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "job quiescence timeout is out of range",
        )
    })?;
    loop {
        if active_process_count()? == 0 {
            return Ok(());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Windows process Job did not become quiescent before its deadline",
            ));
        }
        std::thread::sleep(poll_interval.min(deadline.saturating_duration_since(now)));
    }
}

#[cfg(any(windows, test))]
#[cfg_attr(
    not(windows),
    expect(
        dead_code,
        reason = "see wait_until_job_empty: exit is reported only after the observed Job reports no active process"
    )
)]
fn report_exit_only_after_job_empty<F>(
    status: Option<std::process::ExitStatus>,
    active_process_count: F,
) -> io::Result<Option<std::process::ExitStatus>>
where
    F: FnOnce() -> io::Result<u32>,
{
    let Some(status) = status else {
        return Ok(None);
    };
    if active_process_count()? == 0 {
        Ok(Some(status))
    } else {
        Ok(None)
    }
}

/// A validated canonical Windows SID for the current logon session.
///
/// The SID is intentionally not serializable or printable via `Debug`.
#[cfg(windows)]
pub struct LogonSid(String);

#[cfg(windows)]
impl LogonSid {
    /// Returns the canonical SID string, suitable for a Windows SDDL ACE.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A validated canonical Windows SID for the current user account (`TokenUser`).
///
/// Unlike `TokenLogonSid`, the user account SID is stable across reboots,
/// sign-out/sign-in, RDP sessions, and UAC elevation.
/// The SID is intentionally not serializable or printable via `Debug`.
#[cfg(windows)]
pub struct UserSid(String);

#[cfg(windows)]
impl UserSid {
    /// Returns the canonical SID string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Obtains the process token's single `TokenLogonSid`, returning a canonical SID.
///
/// Errors are deliberately generic and never include token or OS details.
#[cfg(windows)]
pub fn current_logon_sid() -> io::Result<LogonSid> {
    win32::current_logon_sid()
}

/// Obtains the process token's stable `TokenUser` SID, returning a canonical SID.
///
/// Errors are deliberately generic and never include token or OS details.
#[cfg(windows)]
pub fn current_user_sid() -> io::Result<UserSid> {
    win32::current_user_sid()
}

/// Creates a local operator pipe server with a protected SYSTEM/current-logon DACL.
///
/// `name` is a local pipe leaf name, without a path or prefix. Set
/// `first_instance` when this process must be the first server instance.
#[cfg(windows)]
pub fn create_operator_pipe(
    name: &str,
    first_instance: bool,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    win32::create_operator_pipe(name, first_instance)
}

/// Opens a local operator named pipe client using only a local pipe leaf name.
#[cfg(windows)]
pub fn connect_operator_pipe(
    name: &str,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    win32::connect_operator_pipe(name)
}

/// Restricts an existing local directory to its owner and SYSTEM.
/// The DACL is protected from inheritance so a permissive parent cannot widen it.
/// This is intended for LiteCowork-owned coordination directories, not user data.
#[cfg(windows)]
pub fn secure_current_user_directory(path: &std::path::Path) -> io::Result<()> {
    win32::secure_current_user_directory(path)
}

/// Restricts an existing local file to its owner and SYSTEM with a protected DACL.
#[cfg(windows)]
pub fn secure_current_user_file(path: &std::path::Path) -> io::Result<()> {
    win32::secure_current_user_file(path)
}

/// Atomically replaces `destination` with a source file using Windows
/// write-through move semantics. The caller must flush the source file first.
/// Source and destination must be on the same volume.
#[cfg(windows)]
pub fn replace_file_write_through(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> io::Result<()> {
    win32::replace_file_write_through(source, destination)
}

/// Opaque identity for a local Windows directory, using the complete volume serial and
/// 128-bit file identifier returned by the operating system. Its fields are available only
/// to Runtime code that persists them in private local bindings; it intentionally has no
/// `Debug` implementation.
#[cfg(windows)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct DirectoryIdentity {
    volume_serial_number: u64,
    file_id: [u8; 16],
}

#[cfg(windows)]
impl DirectoryIdentity {
    pub fn volume_serial_number(&self) -> u64 {
        self.volume_serial_number
    }

    pub fn file_id(&self) -> [u8; 16] {
        self.file_id
    }
}

/// Metadata for a regular file discovered via handle-relative, no-reparse directory scanning.
#[cfg(windows)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScannedRegularFile {
    /// Root-relative forward-slash path (e.g. `nested/file.txt`).
    pub relative_path: String,
    /// Leaf filename (basename).
    pub file_name: String,
    /// Volume serial number of the file (matching the scanned root's volume).
    pub volume_serial_number: u64,
    /// 128-bit NTFS/ReFS file identifier.
    pub file_id: [u8; 16],
    /// File size in bytes (`EndOfFile`).
    pub size_bytes: u64,
    /// Last-write timestamp as Windows FILETIME (100-nanosecond intervals since 1601-01-01 UTC).
    pub modified_filetime: i64,
}

/// Verified directory handle retained across a local Runtime identity check.
///
/// This handle is not a user-facing grant and must not be serialized or logged.
#[cfg(windows)]
pub struct VerifiedDirectory {
    _handle: win32::OwnedHandle,
    _replacement_handle: Option<win32::OwnedHandle>,
    identity: DirectoryIdentity,
}

#[cfg(windows)]
impl VerifiedDirectory {
    pub fn identity(&self) -> DirectoryIdentity {
        self.identity
    }

    /// Reports whether the retained root is on NTFS, the only Windows filesystem for which
    /// this crate currently relies on documented write-through rename metadata behavior.
    pub fn supports_durable_handle_relative_replace(&self) -> io::Result<bool> {
        let Some(replacement_handle) = &self._replacement_handle else {
            return Ok(false);
        };
        win32::supports_durable_handle_relative_replace(replacement_handle)
    }

    /// Opens an existing regular file beneath this handle without following reparse points.
    /// The returned handle is private Runtime state and must not be logged or serialized.
    /// Requests DELETE so same-directory replacement rename can use the handle.
    pub fn open_regular_file_beneath(
        &self,
        relative_path: &std::path::Path,
    ) -> io::Result<std::fs::File> {
        win32::open_regular_file_beneath(&self._handle, relative_path, true)
    }

    /// Opens an existing regular file for read/digest only (no DELETE access).
    pub fn open_regular_file_beneath_for_observe(
        &self,
        relative_path: &std::path::Path,
    ) -> io::Result<std::fs::File> {
        win32::open_regular_file_beneath(&self._handle, relative_path, false)
    }

    /// Creates an empty, exclusive, same-directory replacement temp beneath this handle.
    /// It is opened for write-through, DACL preservation, and handle-relative rename.
    pub fn create_new_replacement_file_beneath(
        &self,
        relative_path: &std::path::Path,
    ) -> io::Result<std::fs::File> {
        win32::create_new_replacement_file_beneath(&self._handle, relative_path)
    }

    /// Copies the source file's DACL to a newly created replacement file, failing closed
    /// when the descriptor cannot be read or applied exactly enough for this operation.
    pub fn copy_replacement_metadata(
        &self,
        source: &std::fs::File,
        destination: &std::fs::File,
    ) -> io::Result<()> {
        win32::copy_replacement_metadata(source, destination)
    }

    /// Atomically renames an open replacement file over one existing root-relative target.
    /// The destination parent is resolved from the retained root handle; no absolute path is
    /// accepted or constructed.
    pub fn replace_open_file_beneath(
        &self,
        source: &std::fs::File,
        relative_path: &std::path::Path,
    ) -> io::Result<()> {
        let replacement_handle = self
            ._replacement_handle
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "replacement unavailable"))?;
        win32::replace_open_file_beneath(replacement_handle, self.identity, source, relative_path)
    }

    /// Reopens the same local drive-relative path and proves that it still resolves to
    /// this exact volume and 128-bit file identity.
    pub fn revalidate_path(&self, path: &std::path::Path) -> io::Result<()> {
        let current = open_directory_path_without_reparse(path)?;
        if current.identity == self.identity {
            Ok(())
        } else {
            Err(io::Error::other("Windows directory identity changed"))
        }
    }

    /// Creates a new file beneath this retained directory handle, creating missing
    /// parent directories by handle-relative, no-reparse operations. Existing files,
    /// invalid paths, and any unverified/reparse parent fail closed.
    #[cfg(windows)]
    pub fn create_new_file(&self, relative_path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
        win32::create_new_file_beneath(&self._handle, relative_path, bytes)
    }

    /// Creates a new directory beneath this retained handle, opening every child
    /// relative to its verified parent and rejecting reparse points and collisions.
    #[cfg(windows)]
    pub fn create_new_directory(
        &self,
        relative_path: &std::path::Path,
    ) -> io::Result<VerifiedDirectory> {
        win32::create_new_directory_beneath(&self._handle, relative_path)
    }

    /// Sets the readonly attribute on this already verified directory handle.
    #[cfg(windows)]
    pub fn set_read_only(&self) -> io::Result<()> {
        win32::mark_handle_read_only(&self._handle)
    }

    /// Reports whether this directory has a protected DACL containing only explicit
    /// SYSTEM and Owner Rights allow entries.
    #[cfg(windows)]
    pub fn has_protected_system_owner_dacl(&self) -> io::Result<bool> {
        win32::directory_has_protected_system_owner_dacl(&self._handle)
    }

    /// Recursively enumerates regular files beneath this verified directory handle using
    /// strictly handle-relative `NtCreateFile` (`RootDirectory` + `OBJ_DONT_REPARSE`) and
    /// `GetFileInformationByHandleEx(FileFullDirectoryInfo)`.
    ///
    /// Reparse points (junctions, symlinks, mount points) and cross-volume entries are
    /// strictly skipped and never traversed.
    #[cfg(windows)]
    pub fn scan_regular_files_without_reparse(
        &self,
        max_entries: usize,
    ) -> io::Result<Vec<ScannedRegularFile>> {
        self.scan_regular_files_without_reparse_bounded(64, max_entries)
    }

    /// Bounded variant of [`Self::scan_regular_files_without_reparse`] with an explicit
    /// maximum directory depth in addition to the entry ceiling.
    #[cfg(windows)]
    pub fn scan_regular_files_without_reparse_bounded(
        &self,
        max_depth: usize,
        max_entries: usize,
    ) -> io::Result<Vec<ScannedRegularFile>> {
        win32::scan_regular_files_without_reparse(
            &self._handle,
            self.identity,
            max_depth,
            max_entries,
        )
    }
}

/// Opens an absolute local-drive directory without traversing any reparse-point
/// component. UNC, WSL, device-namespace, and unknown-volume paths fail closed.
#[cfg(windows)]
pub fn open_directory_path_without_reparse(
    path: &std::path::Path,
) -> io::Result<VerifiedDirectory> {
    win32::open_directory_path_without_reparse(path)
}

/// Opens an absolute local-drive directory without reparse traversal and requests
/// `READ_CONTROL` for callers that must inspect its security descriptor. Ordinary
/// directory selection keeps using the lower-rights opener above.
#[cfg(windows)]
pub fn open_directory_path_without_reparse_with_read_control(
    path: &std::path::Path,
) -> io::Result<VerifiedDirectory> {
    win32::open_directory_path_without_reparse_with_read_control(path)
}

/// Reports whether an already-open local file has a protected DACL containing only
/// explicit SYSTEM and Owner Rights allow entries. The file handle remains owned by
/// the caller and is never logged or retained.
#[cfg(windows)]
pub fn file_has_protected_system_owner_dacl(file: &std::fs::File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;

    win32::has_protected_system_owner_dacl(file.as_raw_handle(), 0)
}

/// Returns whether two validated absolute local-drive paths overlap by directory
/// ancestry, using Windows ordinal case-insensitive component comparison. UNC,
/// drive-relative, malformed, and noncanonical component paths fail closed.
#[cfg(windows)]
pub fn windows_absolute_paths_overlap(
    left: &std::path::Path,
    right: &std::path::Path,
) -> io::Result<bool> {
    win32::windows_absolute_paths_overlap(left, right)
}

/// A process suspended only after it has been assigned to a private kill-on-close Job Object.
/// Call [`ContainedChild::resume`] to begin executing the command.
#[cfg(windows)]
pub use win32::ContainedChild;

/// Local evidence used to bind a process ID to its start, executable, and token owner.
/// This value is private Runtime state and must not be projected or logged.
#[cfg(windows)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentProcessDetails {
    pub process_id: u32,
    pub creation_filetime: u64,
    pub owner_sid: Vec<u8>,
    pub executable_path: std::path::PathBuf,
}

/// Read identity evidence through the still-owned process handle returned at spawn.
#[cfg(windows)]
pub fn contained_child_process_details(child: &ContainedChild) -> io::Result<AgentProcessDetails> {
    win32::contained_child_process_details(child)
}

/// Reopen a prior process ID for read-only identity comparison. A missing process is
/// returned as `None`; any other observation failure remains an error.
#[cfg(windows)]
pub fn agent_process_details(process_id: u32) -> io::Result<Option<AgentProcessDetails>> {
    win32::agent_process_details(process_id)
}

/// Optional resource limits enforced on a Windows Job Object in addition to `KILL_ON_JOB_CLOSE`.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct JobResourceLimits {
    /// Maximum number of simultaneously active processes in the Job Object.
    pub max_active_processes: Option<u32>,
    /// Maximum committed memory across all processes in the Job Object, in bytes.
    pub max_job_memory_bytes: Option<usize>,
    /// Hard CPU rate cap as a whole percentage (`1..=100`).
    pub cpu_rate_percent: Option<u32>,
}

/// Starts a process suspended, assigns it to a kill-on-close Job Object, and returns it without
/// allowing its main thread to execute. If containment setup fails, the suspended process is
/// terminated and reaped; no uncontained process is returned.
#[cfg(windows)]
pub fn spawn_kill_on_drop_job(command: std::process::Command) -> io::Result<ContainedChild> {
    win32::spawn_kill_on_drop_job(command)
}

/// Starts a process suspended and assigns it to a kill-on-close Job Object configured with
/// `limits` (`ACTIVE_PROCESS`, `JOB_MEMORY`, and/or hard `CPU_RATE_CONTROL`) before returning.
#[cfg(windows)]
pub fn spawn_kill_on_drop_job_with_limits(
    command: std::process::Command,
    limits: JobResourceLimits,
) -> io::Result<ContainedChild> {
    win32::spawn_kill_on_drop_job_with_limits(command, limits)
}

/// Applies `JobResourceLimits` to the Job Object owning an existing [`ContainedChild`].
#[cfg(windows)]
pub fn apply_job_resource_limits(
    child: &ContainedChild,
    limits: JobResourceLimits,
) -> io::Result<()> {
    win32::apply_job_resource_limits(child, limits)
}

#[cfg(all(test, windows))]
fn spawn_kill_on_drop_job_fail_before_assignment(
    command: std::process::Command,
) -> io::Result<ContainedChild> {
    win32::spawn_kill_on_drop_job_fail_before_assignment(command)
}

#[cfg(any(windows, test))]
fn parse_canonical_sid(value: &str) -> Option<(u64, Vec<u32>)> {
    let mut parts = value.split('-');
    if parts.next()? != "S" || parts.next()? != "1" {
        return None;
    }
    let authority = parse_decimal(parts.next()?, (1_u64 << 48) - 1)?;
    let subauthorities: Vec<u32> = parts
        .map(|part| parse_decimal(part, u32::MAX as u64).map(|n| n as u32))
        .collect::<Option<_>>()?;
    if subauthorities.len() > 15 || format_sid(authority, &subauthorities) != value {
        return None;
    }
    Some((authority, subauthorities))
}

#[cfg(any(windows, test))]
fn parse_decimal(value: &str, maximum: u64) -> Option<u64> {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return None;
    }
    let parsed = value.parse::<u64>().ok()?;
    (parsed <= maximum).then_some(parsed)
}

#[cfg(any(windows, test))]
fn format_sid(authority: u64, subauthorities: &[u32]) -> String {
    let mut value = format!("S-1-{authority}");
    for subauthority in subauthorities {
        value.push('-');
        value.push_str(&subauthority.to_string());
    }
    value
}

#[cfg(any(windows, test))]
fn pipe_path(name: &str) -> io::Result<String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name
            .chars()
            .any(|character| matches!(character, '\0' | '\\' | '/' | ':'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid local pipe name",
        ));
    }
    Ok(format!("\\\\.\\pipe\\{name}"))
}

#[cfg(any(windows, test))]
fn format_pipe_dacl(sid: &str) -> Option<String> {
    parse_canonical_sid(sid)?;
    Some(format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})"))
}

#[cfg(any(windows, test))]
const OPERATOR_PIPE_MAX_INSTANCES: u32 = 32;

#[cfg(windows)]
pub(crate) mod win32 {
    use super::{
        DirectoryIdentity, JobResourceLimits, LogonSid, OPERATOR_PIPE_MAX_INSTANCES,
        ScannedRegularFile, UserSid, VerifiedDirectory, format_pipe_dacl, format_sid,
        parse_canonical_sid, pipe_path, report_exit_only_after_job_empty, wait_until_job_empty,
    };
    use std::{
        io,
        mem::{offset_of, size_of},
        os::windows::ffi::OsStrExt,
        path::Path,
        process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus},
        ptr, slice,
        time::{Duration, Instant},
    };
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
            FILETIME, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
            LocalFree, OBJ_DONT_REPARSE, STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_EXISTS,
            UNICODE_STRING,
        },
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_FILE_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
        },
        Security::{
            DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetLengthSid,
            GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
            IsValidSid, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
            SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, TOKEN_GROUPS, TOKEN_QUERY,
            TOKEN_USER, TokenLogonSid, TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION,
        },
        Storage::FileSystem::{
            CreateFileW, DELETE, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TAG_INFO,
            FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_FULL_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_STANDARD_INFO, FILE_STREAM_INFO, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES,
            FileAttributeTagInfo, FileBasicInfo, FileFullDirectoryInfo,
            FileFullDirectoryRestartInfo, FileIdInfo, FileStandardInfo, FileStreamInfo,
            FlushFileBuffers,
            GetDriveTypeW, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
            GetVolumeInformationByHandleW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            MoveFileExW, OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle,
            VOLUME_NAME_GUID, WRITE_DAC, WRITE_OWNER, WriteFile,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
                JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
                JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicAccountingInformation, JobObjectCpuRateControlInformation,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                CREATE_BREAKAWAY_FROM_JOB, CREATE_SUSPENDED, GetCurrentProcess, GetProcessTimes,
                OpenProcess, OpenProcessToken, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SET_QUOTA, PROCESS_TERMINATE, QueryFullProcessImageNameW, ResumeThread,
                THREAD_SUSPEND_RESUME,
            },
        },
    };
    use windows_sys::{
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
                FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_RENAME_INFORMATION_0,
                FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT, FILE_WRITE_THROUGH,
                FileRenameInformationEx, NtCreateFile, NtSetInformationFile,
            },
        },
        Win32::System::IO::IO_STATUS_BLOCK,
    };
    const MAX_TOKEN_INFO_BYTES: usize = 64 * 1024;
    // Align with Operator IPC body/response scale: a 1s wait falsely times out
    // healthy long-running contained children and then masks kill as success.
    const CHILD_WAIT_QUIESCENCE_TIMEOUT: Duration = Duration::from_secs(60);
    const CHILD_WAIT_CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);
    const SID_HEADER_BYTES: usize = 8;
    const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    pub(super) struct OwnedHandle(HANDLE);
    // SAFETY: Win32 HANDLE values are process-wide kernel object references and
    // may be waited on, used, and closed from any thread. Ownership remains
    // unique because this wrapper is not Clone and the raw handle is private.
    unsafe impl Send for OwnedHandle {}

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `OwnedHandle` is constructed only from a successful
                // Win32 handle-producing call and owns that handle until drop.
                unsafe { CloseHandle(self.0) };
            }
        }
    }
    struct OwnedSecurityDescriptor(*mut std::ffi::c_void);
    include!("win32_parts/part01.rs");
    include!("win32_parts/part02.rs");
    include!("win32_parts/part03.rs");
}

include!("lib_tests.rs");
