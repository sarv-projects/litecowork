//! User-mode Windows AppContainer primitives (zero-capability isolation + Job Object containment).

#![allow(unsafe_code)]

use crate::{JobResourceLimits, win32};
use std::{
    ffi::c_void,
    io,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER,
        GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, S_OK,
        SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
            SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
            TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        DACL_SECURITY_INFORMATION, FreeSid, IsValidSid, PSID, SECURITY_CAPABILITIES,
        SID_AND_ATTRIBUTES, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    },
    Storage::FileSystem::{
        DELETE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    },
    System::{
        JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject},
        Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, ResumeThread, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
            WaitForSingleObject,
        },
    },
};
use windows_sys::core::{HRESULT, PCWSTR};

const HRESULT_ERROR_ALREADY_EXISTS: HRESULT = (0x8007_0000_u32 | ERROR_ALREADY_EXISTS) as i32;
const MAX_PROFILE_NAME_LEN: usize = 64;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreatePipe(
        h_read: *mut HANDLE,
        h_write: *mut HANDLE,
        attributes: *const windows_sys::Win32::Security::SECURITY_ATTRIBUTES,
        size: u32,
    ) -> i32;
}

#[link(name = "userenv")]
unsafe extern "system" {
    fn CreateAppContainerProfile(
        pszappcontainername: PCWSTR,
        pszdisplayname: PCWSTR,
        pszdescription: PCWSTR,
        pcapabilities: *const SID_AND_ATTRIBUTES,
        dwcapabilitycount: u32,
        ppsidappcontainersid: *mut PSID,
    ) -> HRESULT;

    fn DeriveAppContainerSidFromAppContainerName(
        pszappcontainername: PCWSTR,
        ppsidappcontainersid: *mut PSID,
    ) -> HRESULT;

    fn DeleteAppContainerProfile(pszappcontainername: PCWSTR) -> HRESULT;
}

struct OwnedSid(PSID);

// SAFETY: A Windows SID allocated by userenv is an immutable byte buffer owned
// exclusively by this wrapper and freed via FreeSid on drop.
unsafe impl Send for OwnedSid {}
unsafe impl Sync for OwnedSid {}

impl Drop for OwnedSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by CreateAppContainerProfile or
            // DeriveAppContainerSidFromAppContainerName and must be freed with FreeSid.
            unsafe { FreeSid(self.0) };
        }
    }
}

struct OwnedLocalPtr(*mut c_void);

impl Drop for OwnedLocalPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a Win32 API that requires LocalFree.
            unsafe { LocalFree(self.0) };
        }
    }
}

struct OwnedAttrList {
    _storage: Vec<usize>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl Drop for OwnedAttrList {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` was initialized by InitializeProcThreadAttributeList.
            unsafe { DeleteProcThreadAttributeList(self.ptr) };
        }
    }
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 HANDLE values are process-wide kernel object references owned
// exclusively by this wrapper until closed on drop.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is a live owned handle.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn to_wide_null(value: &str) -> io::Result<Vec<u16>> {
    if value.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "string contains interior NUL",
        ));
    }
    Ok(value.encode_utf16().chain(std::iter::once(0)).collect())
}

fn path_to_wide_null(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.is_empty() || wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Windows path",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn validate_profile_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > MAX_PROFILE_NAME_LEN
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid AppContainer profile name",
        ));
    }
    Ok(())
}

fn sid_to_string(sid: PSID) -> io::Result<String> {
    // SAFETY: Caller passes a live SID pointer; IsValidSid validates its layout.
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return Err(io::Error::other("invalid AppContainer SID"));
    }
    let mut wide_ptr: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` is validated above and `wide_ptr` is a writable out-pointer.
    if unsafe { ConvertSidToStringSidW(sid, &mut wide_ptr) } == 0 || wide_ptr.is_null() {
        return Err(io::Error::other("failed to format AppContainer SID"));
    }
    let _guard = OwnedLocalPtr(wide_ptr.cast());
    let mut len = 0usize;
    // SAFETY: ConvertSidToStringSidW returns a NUL-terminated UTF-16 string.
    while unsafe { *wide_ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` stops at the NUL terminator inside the allocated buffer.
    let slice = unsafe { std::slice::from_raw_parts(wide_ptr, len) };
    String::from_utf16(slice).map_err(|_| io::Error::other("invalid UTF-16 SID string"))
}

/// A Windows AppContainer profile and its derived package SID (`S-1-15-2-...`).
pub struct AppContainerProfile {
    name: String,
    sid: OwnedSid,
    sid_string: String,
}

impl AppContainerProfile {
    /// Creates a new zero-capability AppContainer profile, or opens the existing profile
    /// with the same name and derives its package SID.
    pub fn create_or_open(name: &str, display_name: &str, description: &str) -> io::Result<Self> {
        validate_profile_name(name)?;
        let name_wide = to_wide_null(name)?;
        let display_wide = to_wide_null(display_name)?;
        let desc_wide = to_wide_null(description)?;
        let mut sid: PSID = ptr::null_mut();

        // SAFETY: All input strings are NUL-terminated UTF-16 buffers alive for the call;
        // capability list is null with count 0 (zero capabilities).
        let hr = unsafe {
            CreateAppContainerProfile(
                name_wide.as_ptr(),
                display_wide.as_ptr(),
                desc_wide.as_ptr(),
                ptr::null(),
                0,
                &mut sid,
            )
        };
        if hr == S_OK && !sid.is_null() {
            let owned = OwnedSid(sid);
            let sid_string = sid_to_string(owned.0)?;
            return Ok(Self {
                name: name.to_owned(),
                sid: owned,
                sid_string,
            });
        }
        if hr == HRESULT_ERROR_ALREADY_EXISTS {
            return Self::derive(name);
        }
        Err(io::Error::other(format!(
            "CreateAppContainerProfile failed (HRESULT 0x{:08x})",
            hr as u32
        )))
    }

    /// Derives the package SID for an AppContainer profile name without modifying profile storage.
    pub fn derive(name: &str) -> io::Result<Self> {
        validate_profile_name(name)?;
        let name_wide = to_wide_null(name)?;
        let mut sid: PSID = ptr::null_mut();
        // SAFETY: `name_wide` is NUL-terminated and `sid` is a writable output slot.
        let hr = unsafe { DeriveAppContainerSidFromAppContainerName(name_wide.as_ptr(), &mut sid) };
        if hr != S_OK || sid.is_null() {
            return Err(io::Error::other(format!(
                "DeriveAppContainerSidFromAppContainerName failed (HRESULT 0x{:08x})",
                hr as u32
            )));
        }
        let owned = OwnedSid(sid);
        let sid_string = sid_to_string(owned.0)?;
        Ok(Self {
            name: name.to_owned(),
            sid: owned,
            sid_string,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the canonical package SID string (e.g. `S-1-15-2-...`).
    pub fn sid_string(&self) -> &str {
        &self.sid_string
    }

    /// Grants this AppContainer package SID explicit read/write/execute/delete access
    /// (inherited to child files and subdirectories) on an existing Attempt scratch directory.
    pub fn grant_directory_read_write(&self, directory: &Path) -> io::Result<()> {
        grant_appcontainer_directory_access(directory, self)
    }

    /// Grants this AppContainer package SID explicit read/execute access (no write/delete,
    /// inherited to child files and subdirectories) on an existing read-only directory.
    pub fn grant_directory_read_execute(&self, directory: &Path) -> io::Result<()> {
        grant_appcontainer_directory_read_execute(directory, self)
    }

    /// Deletes this AppContainer profile from Windows user profile storage.
    pub fn delete(self) -> io::Result<()> {
        delete_appcontainer_profile(&self.name)
    }
}

/// Deletes an AppContainer profile by name via `DeleteAppContainerProfile`.
pub fn delete_appcontainer_profile(name: &str) -> io::Result<()> {
    validate_profile_name(name)?;
    let name_wide = to_wide_null(name)?;
    // SAFETY: `name_wide` is a NUL-terminated UTF-16 string alive for the call.
    let hr = unsafe { DeleteAppContainerProfile(name_wide.as_ptr()) };
    if hr != S_OK {
        return Err(io::Error::other(format!(
            "DeleteAppContainerProfile failed (HRESULT 0x{:08x})",
            hr as u32
        )));
    }
    Ok(())
}

/// Adds an explicit inheritable read/write ACE for `profile`'s package SID to `directory`.
pub fn grant_appcontainer_directory_access(
    directory: &Path,
    profile: &AppContainerProfile,
) -> io::Result<()> {
    grant_appcontainer_directory_permissions(
        directory,
        profile,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE,
    )
}

/// Adds an explicit inheritable read/execute ACE (no write/delete) for `profile`'s
/// package SID to `directory`.
pub fn grant_appcontainer_directory_read_execute(
    directory: &Path,
    profile: &AppContainerProfile,
) -> io::Result<()> {
    grant_appcontainer_directory_permissions(
        directory,
        profile,
        FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
    )
}

fn grant_appcontainer_directory_permissions(
    directory: &Path,
    profile: &AppContainerProfile,
    permissions: u32,
) -> io::Result<()> {
    let path_wide = path_to_wide_null(directory)?;
    let mut old_dacl = ptr::null_mut();
    let mut security_descriptor = ptr::null_mut();

    // SAFETY: `path_wide` is NUL-terminated; output pointers are writable and the
    // returned security descriptor is freed via OwnedLocalPtr.
    let get_status = unsafe {
        GetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut old_dacl,
            ptr::null_mut(),
            &mut security_descriptor,
        )
    };
    if get_status != 0 {
        return Err(io::Error::other(format!(
            "GetNamedSecurityInfoW failed ({get_status})"
        )));
    }
    let _sd_guard = OwnedLocalPtr(security_descriptor);

    let mut explicit_access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: permissions,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: profile.sid.0.cast(),
        },
    };
    let mut new_dacl = ptr::null_mut();
    // SAFETY: `explicit_access` references the live AppContainer SID and `old_dacl`
    // points into the live security descriptor; `new_dacl` is freed via OwnedLocalPtr.
    let acl_status = unsafe { SetEntriesInAclW(1, &mut explicit_access, old_dacl, &mut new_dacl) };
    if acl_status != 0 || new_dacl.is_null() {
        return Err(io::Error::other(format!(
            "SetEntriesInAclW failed ({acl_status})"
        )));
    }
    let _dacl_guard = OwnedLocalPtr(new_dacl.cast());

    // SAFETY: `path_wide` and `new_dacl` remain valid for the synchronous call.
    let set_status = unsafe {
        SetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl,
            ptr::null_mut(),
        )
    };
    if set_status != 0 {
        return Err(io::Error::other(format!(
            "SetNamedSecurityInfoW failed ({set_status})"
        )));
    }
    Ok(())
}

/// A process spawned suspended inside a zero-capability AppContainer and assigned to a
/// hardened kill-on-close Job Object. Call [`AppContainerProcess::resume`] to start execution.
pub struct AppContainerProcess {
    process: OwnedHandle,
    primary_thread: OwnedHandle,
    job: OwnedHandle,
    process_id: u32,
    resumed: bool,
    finished: bool,
}

impl AppContainerProcess {
    pub fn id(&self) -> u32 {
        self.process_id
    }

    pub fn resume(&mut self) -> io::Result<()> {
        if self.resumed || self.finished {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "AppContainer process cannot be resumed in its current state",
            ));
        }
        // SAFETY: `primary_thread` is an owned handle to the suspended primary thread.
        let prev_count = unsafe { ResumeThread(self.primary_thread.0) };
        if prev_count != 1 {
            let _ = self.kill_tree();
            return Err(io::Error::other("failed to resume AppContainer process"));
        }
        self.resumed = true;
        Ok(())
    }

    pub fn kill_tree(&mut self) -> io::Result<()> {
        // SAFETY: `job` is an owned Job Object handle.
        let ok = unsafe { TerminateJobObject(self.job.0, 1) };
        if ok == 0 {
            return Err(io::Error::other("TerminateJobObject failed"));
        }
        Ok(())
    }

    /// Waits up to `timeout` for the AppContainer process and all Job Object descendants to exit,
    /// returning the direct process exit code.
    pub fn wait(&mut self, timeout: Duration) -> io::Result<u32> {
        if !self.resumed || self.finished {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "AppContainer process cannot be waited in its current state",
            ));
        }
        let deadline = Instant::now() + timeout;
        let wait_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: `process` is a live owned process handle.
        let wait_result = unsafe { WaitForSingleObject(self.process.0, wait_ms) };
        if wait_result == WAIT_TIMEOUT {
            let _ = self.kill_tree();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "AppContainer process timed out",
            ));
        }
        if wait_result != WAIT_OBJECT_0 {
            let _ = self.kill_tree();
            return Err(io::Error::other("WaitForSingleObject failed"));
        }
        let mut exit_code = 0_u32;
        // SAFETY: `process` has exited and `exit_code` is a writable output slot.
        if unsafe { GetExitCodeProcess(self.process.0, &mut exit_code) } == 0 {
            return Err(io::Error::other("GetExitCodeProcess failed"));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Err(err) = win32::wait_for_raw_job_quiescence(self.job.0, remaining) {
            let _ = self.kill_tree();
            return Err(err);
        }
        self.finished = true;
        Ok(exit_code)
    }
}

/// Spawns `application_path` suspended inside a zero-capability (`CapabilityCount = 0`)
/// AppContainer bound to `profile` and assigns it to a kill-on-close Job Object configured
/// with `job_limits` before returning.
pub fn spawn_zero_capability_appcontainer(
    profile: &AppContainerProfile,
    application_path: &Path,
    command_line: &str,
    working_directory: Option<&Path>,
    job_limits: JobResourceLimits,
) -> io::Result<AppContainerProcess> {
    spawn_zero_capability_appcontainer_inner(
        profile,
        application_path,
        command_line,
        working_directory,
        job_limits,
        None,
    )
}

/// Piped-stdio variant for brokered transports (ACP): the child inherits
/// stdin/stdout/stderr pipe ends; the parent keeps the opposite ends as
/// blocking File handles. Child ends are closed in the parent after spawn.
pub fn spawn_zero_capability_appcontainer_piped(
    profile: &AppContainerProfile,
    application_path: &Path,
    command_line: &str,
    working_directory: Option<&Path>,
    job_limits: JobResourceLimits,
) -> io::Result<(
    AppContainerProcess,
    std::fs::File,
    std::fs::File,
    std::fs::File,
)> {
    use std::os::windows::io::FromRawHandle;
    unsafe fn create_pipe_pair() -> io::Result<(HANDLE, HANDLE)> {
        let mut read_end: HANDLE = ptr::null_mut();
        let mut write_end: HANDLE = ptr::null_mut();
        // SAFETY: SECURITY_ATTRIBUTES is a plain Win32 POD struct where all-zeroes is valid.
        let mut sa = unsafe { std::mem::zeroed::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() };
        sa.nLength = size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32;
        sa.bInheritHandle = 1;
        if unsafe { CreatePipe(&mut read_end, &mut write_end, &sa, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((read_end, write_end))
    }
    unsafe fn close_handle(handle: HANDLE) {
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            // SAFETY: handle is a live pipe end owned by this function.
            let _ = unsafe { CloseHandle(handle) };
        }
    }
    let (stdin_read, stdin_write) = unsafe { create_pipe_pair() }?;
    let (stdout_read, stdout_write) = match unsafe { create_pipe_pair() } {
        Ok(pair) => pair,
        Err(error) => {
            unsafe { close_handle(stdin_read); close_handle(stdin_write); }
            return Err(error);
        }
    };
    let (stderr_read, stderr_write) = match unsafe { create_pipe_pair() } {
        Ok(pair) => pair,
        Err(error) => {
            unsafe {
                close_handle(stdin_read);
                close_handle(stdin_write);
                close_handle(stdout_read);
                close_handle(stdout_write);
            }
            return Err(error);
        }
    };
    // Parent ends must not be inherited by grandchildren the child spawns.
    for handle in [stdin_write, stdout_read, stderr_read] {
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0); }
    }
    let result = spawn_zero_capability_appcontainer_inner(
        profile,
        application_path,
        command_line,
        working_directory,
        job_limits,
        Some((stdin_read, stdout_write, stderr_write)),
    );
    unsafe {
        close_handle(stdin_read);
        close_handle(stdout_write);
        close_handle(stderr_write);
    }
    let process = result?;
    let stdin = unsafe { std::fs::File::from_raw_handle(stdin_write as _) };
    let stdout = unsafe { std::fs::File::from_raw_handle(stdout_read as _) };
    let stderr = unsafe { std::fs::File::from_raw_handle(stderr_read as _) };
    Ok((process, stdin, stdout, stderr))
}

fn spawn_zero_capability_appcontainer_inner(
    profile: &AppContainerProfile,
    application_path: &Path,
    command_line: &str,
    working_directory: Option<&Path>,
    job_limits: JobResourceLimits,
    stdio: Option<(HANDLE, HANDLE, HANDLE)>,
) -> io::Result<AppContainerProcess> {
    // 1. Create and configure the Job Object before creating the process.
    // SAFETY: Null security attributes create an unnamed, non-inheritable Job Object.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() || job == INVALID_HANDLE_VALUE {
        return Err(io::Error::other("CreateJobObjectW failed"));
    }
    let job = OwnedHandle(job);
    win32::configure_job_object_limits(job.0, job_limits)?;

    // 2. Initialize the ProcThreadAttributeList with zero-capability SECURITY_CAPABILITIES.
    let mut security_capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid.0,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let mut attr_list_size = 0usize;
    // SAFETY: Sizing query for a 1-attribute PROC_THREAD_ATTRIBUTE_LIST.
    let sized = unsafe {
        InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attr_list_size)
    };
    let size_err = unsafe { GetLastError() };
    if sized != 0 || size_err != ERROR_INSUFFICIENT_BUFFER || attr_list_size == 0 {
        return Err(io::Error::other(
            "InitializeProcThreadAttributeList sizing failed",
        ));
    }
    let mut attr_storage = vec![0usize; attr_list_size.div_ceil(size_of::<usize>())];
    let attr_ptr = attr_storage.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    // SAFETY: `attr_storage` is suitably aligned and sized to `attr_list_size` bytes.
    if unsafe { InitializeProcThreadAttributeList(attr_ptr, 1, 0, &mut attr_list_size) } == 0 {
        return Err(io::Error::other("InitializeProcThreadAttributeList failed"));
    }
    let attr_list = OwnedAttrList {
        _storage: attr_storage,
        ptr: attr_ptr,
    };

    // SAFETY: `attr_list` is initialized and `security_capabilities` remains alive
    // through the CreateProcessW call below.
    if unsafe {
        UpdateProcThreadAttribute(
            attr_list.ptr,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            (&mut security_capabilities as *mut SECURITY_CAPABILITIES).cast(),
            size_of::<SECURITY_CAPABILITIES>(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::other(
            "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed",
        ));
    }

    // 3. Prepare startup info and UTF-16 arguments.
    let app_wide = path_to_wide_null(application_path)?;
    let mut cmd_wide = to_wide_null(command_line)?;
    let cwd_wide = working_directory.map(path_to_wide_null).transpose()?;
    let cwd_ptr = cwd_wide
        .as_ref()
        .map_or(ptr::null(), |buf| buf.as_ptr());

    let mut startup_info = STARTUPINFOEXW::default();
    startup_info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup_info.lpAttributeList = attr_list.ptr;
    let inherit_handles: i32 = if let Some((stdin, stdout, stderr)) = stdio {
        startup_info.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
        startup_info.StartupInfo.hStdInput = stdin;
        startup_info.StartupInfo.hStdOutput = stdout;
        startup_info.StartupInfo.hStdError = stderr;
        1
    } else {
        0
    };

    let mut process_info = PROCESS_INFORMATION::default();
    let base_flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW;

    // Try with CREATE_BREAKAWAY_FROM_JOB first, falling back to nested Job Objects on
    // ERROR_ACCESS_DENIED (Windows 8+ supports nested jobs).
    // SAFETY: All pointers reference live buffers for the duration of CreateProcessW.
    let mut created = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmd_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            inherit_handles,
            base_flags | CREATE_BREAKAWAY_FROM_JOB,
            ptr::null(),
            cwd_ptr,
            &mut startup_info.StartupInfo,
            &mut process_info,
        )
    };
    if created == 0 && unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
        cmd_wide = to_wide_null(command_line)?;
        // SAFETY: Same live buffers; retry without breakaway flag.
        created = unsafe {
            CreateProcessW(
                app_wide.as_ptr(),
                cmd_wide.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                inherit_handles,
                base_flags,
                ptr::null(),
                cwd_ptr,
                &mut startup_info.StartupInfo,
                &mut process_info,
            )
        };
    }
    if created == 0
        || process_info.hProcess.is_null()
        || process_info.hThread.is_null()
    {
        let err = unsafe { GetLastError() };
        return Err(io::Error::other(format!(
            "CreateProcessW in AppContainer failed (Win32 error {err})"
        )));
    }

    let process = OwnedHandle(process_info.hProcess);
    let primary_thread = OwnedHandle(process_info.hThread);

    // 4. Assign the still-suspended process to the hardened Job Object.
    // SAFETY: Both handles are live and the process has not been resumed.
    if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
        // SAFETY: Terminate the suspended process so no uncontained process escapes.
        unsafe { TerminateProcess(process.0, 1) };
        return Err(io::Error::other(
            "AssignProcessToJobObject failed for AppContainer process",
        ));
    }

    Ok(AppContainerProcess {
        process,
        primary_thread,
        job,
        process_id: process_info.dwProcessId,
        resumed: false,
        finished: false,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        AppContainerProfile, delete_appcontainer_profile, spawn_zero_capability_appcontainer,
        spawn_zero_capability_appcontainer_piped,
    };
    use crate::JobResourceLimits;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::Duration,
    };

    static SEQUENCE: AtomicU64 = AtomicU64::new(1);

    struct ProfileCleanup(String);
    impl Drop for ProfileCleanup {
        fn drop(&mut self) {
            let _ = delete_appcontainer_profile(&self.0);
        }
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "litecowork-appcontainer-test-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("create temp scratch directory");
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn zero_capability_appcontainer_piped_stdio_round_trips() {
        use std::io::{Read, Write};
        let profile_name = format!(
            "LiteCowork.Test.Piped.{}.{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let _cleanup = ProfileCleanup(profile_name.clone());
        let profile = AppContainerProfile::create_or_open(
            &profile_name,
            "LiteCowork Test Container",
            "Piped-stdio AppContainer unit test profile",
        )
        .expect("create AppContainer profile");
        let scratch = TempDir::new();
        profile
            .grant_directory_read_write(&scratch.0)
            .expect("grant AppContainer read/write ACE on scratch directory");
        let system_root =
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let cmd_path = Path::new(&system_root).join("System32").join("cmd.exe");
        let limits = JobResourceLimits {
            max_active_processes: Some(4),
            max_job_memory_bytes: Some(256 * 1024 * 1024),
            cpu_rate_percent: Some(50),
        };
        let (mut child, _stdin, mut stdout, _stderr) = spawn_zero_capability_appcontainer_piped(
            &profile,
            &cmd_path,
            "cmd.exe /c echo hello-from-container",
            Some(&scratch.0),
            limits,
        )
        .expect("spawn piped AppContainer child");
        child.resume().expect("resume piped AppContainer child");
        let mut output = String::new();
        stdout.read_to_string(&mut output).expect("read child stdout");
        let exit_code = child
            .wait(Duration::from_secs(15))
            .expect("wait for piped AppContainer child");
        assert_eq!(exit_code, 0);
        assert!(
            output.contains("hello-from-container"),
            "piped stdout round-trip failed: {output:?}"
        );
        profile.delete().expect("delete AppContainer profile cleanly");
    }

    #[test]
    fn zero_capability_appcontainer_creates_spawns_and_cleans_up() {
        let profile_name = format!(
            "LiteCowork.Test.ZeroCap.{}.{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let _cleanup = ProfileCleanup(profile_name.clone());

        let profile = AppContainerProfile::create_or_open(
            &profile_name,
            "LiteCowork Test Container",
            "Zero-capability AppContainer unit test profile",
        )
        .expect("create AppContainer profile");

        assert!(
            profile.sid_string().starts_with("S-1-15-2-"),
            "expected AppContainer package SID (S-1-15-2-*), got {}",
            profile.sid_string()
        );

        let derived = AppContainerProfile::derive(&profile_name)
            .expect("derive package SID from profile name");
        assert_eq!(derived.sid_string(), profile.sid_string());

        let scratch = TempDir::new();
        profile
            .grant_directory_read_write(&scratch.0)
            .expect("grant AppContainer read/write ACE on scratch directory");

        let system_root =
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let cmd_path = Path::new(&system_root).join("System32").join("cmd.exe");

        let limits = JobResourceLimits {
            max_active_processes: Some(4),
            max_job_memory_bytes: Some(256 * 1024 * 1024),
            cpu_rate_percent: Some(50),
        };
        let mut child = spawn_zero_capability_appcontainer(
            &profile,
            &cmd_path,
            "cmd.exe /c exit 0",
            Some(&scratch.0),
            limits,
        )
        .expect("spawn benign system executable inside zero-capability AppContainer");

        assert!(child.id() != 0);
        child.resume().expect("resume AppContainer process");
        let exit_code = child
            .wait(Duration::from_secs(15))
            .expect("wait for AppContainer process exit");
        assert_eq!(exit_code, 0, "AppContainer child must exit cleanly with 0");

        // Explicitly delete the profile and verify DeleteAppContainerProfile succeeds.
        profile
            .delete()
            .expect("delete AppContainer profile cleanly");
    }
}
