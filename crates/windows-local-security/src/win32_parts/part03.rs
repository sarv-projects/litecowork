    pub(crate) fn configure_job_object_limits(
        job: HANDLE,
        resource_limits: JobResourceLimits,
    ) -> io::Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        if let Some(max_active_processes) = resource_limits.max_active_processes {
            if max_active_processes == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "max_active_processes must be at least 1",
                ));
            }
            limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            limits.BasicLimitInformation.ActiveProcessLimit = max_active_processes;
        }

        if let Some(max_job_memory_bytes) = resource_limits.max_job_memory_bytes {
            if max_job_memory_bytes == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "max_job_memory_bytes must be positive",
                ));
            }
            limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            limits.JobMemoryLimit = max_job_memory_bytes;
        }

        // SAFETY: `limits` has the exact structure and size required by
        // JobObjectExtendedLimitInformation and `job` is a live Job Object handle.
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            return Err(containment_error());
        }

        if let Some(cpu_rate_percent) = resource_limits.cpu_rate_percent {
            if !(1..=100).contains(&cpu_rate_percent) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cpu_rate_percent must be in 1..=100",
                ));
            }
            let cpu_info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
                ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE
                    | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
                Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
                    CpuRate: cpu_rate_percent * 100,
                },
            };
            // SAFETY: `cpu_info` has the exact structure and size required by
            // JobObjectCpuRateControlInformation and `job` is a live Job Object handle.
            let cpu_configured = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectCpuRateControlInformation,
                    (&cpu_info as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                    size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                )
            };
            if cpu_configured == 0 {
                return Err(containment_error());
            }
        }

        Ok(())
    }
    pub(super) fn apply_job_resource_limits(
        child: &ContainedChild,
        limits: JobResourceLimits,
    ) -> io::Result<()> {
        configure_job_object_limits(child.job.0, limits)
    }
    pub(super) fn spawn_kill_on_drop_job(mut command: Command) -> io::Result<ContainedChild> {
        spawn_kill_on_drop_job_inner(&mut command, JobResourceLimits::default(), false)
    }
    pub(super) fn spawn_kill_on_drop_job_with_limits(
        mut command: Command,
        limits: JobResourceLimits,
    ) -> io::Result<ContainedChild> {
        spawn_kill_on_drop_job_inner(&mut command, limits, false)
    }
    #[cfg(test)]
    pub(super) fn spawn_kill_on_drop_job_fail_before_assignment(
        mut command: Command,
    ) -> io::Result<ContainedChild> {
        spawn_kill_on_drop_job_inner(&mut command, JobResourceLimits::default(), true)
    }
    fn spawn_kill_on_drop_job_inner(
        command: &mut Command,
        resource_limits: JobResourceLimits,
        inject_assignment_failure: bool,
    ) -> io::Result<ContainedChild> {
        use std::os::windows::process::CommandExt;

        // Configure the kill-on-close policy and optional resource limits before process creation.
        // SAFETY: Null security attributes create an unnamed, non-inheritable
        // Job Object that is owned exclusively by the returned wrapper.
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() || job == INVALID_HANDLE_VALUE {
            return Err(containment_error());
        }
        let job = OwnedHandle(job);
        configure_job_object_limits(job.0, resource_limits)?;

        // Try CREATE_BREAKAWAY_FROM_JOB first so the agent host leaves permissive
        // parent jobs when allowed; fall back to nested Job Objects (Windows 8+)
        // when the parent job disallows breakaway (ERROR_ACCESS_DENIED).
        command.creation_flags(CREATE_SUSPENDED | CREATE_BREAKAWAY_FROM_JOB);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                command.creation_flags(CREATE_SUSPENDED);
                command.spawn()?
            }
            Err(error) => return Err(error),
        };

        // Retain the primary thread handle while the process is still
        // suspended. Reopening a thread by its numeric ID at resume time could
        // target an unrelated process if the child had been externally killed
        // and the operating system reused its process/thread IDs.
        let primary_thread = match primary_thread_handle(child.id()) {
            Ok(thread) => thread,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(containment_error());
            }
        };

        if inject_assignment_failure {
            let _ = child.kill();
            let _ = child.wait();
            return Err(containment_error());
        }

        // SAFETY: The child was created suspended, so its main thread cannot
        // execute or create descendants before Job assignment completes.
        let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, child.id()) };
        if process.is_null() || process == INVALID_HANDLE_VALUE {
            let _ = child.kill();
            let _ = child.wait();
            return Err(containment_error());
        }
        let process = OwnedHandle(process);
        // SAFETY: The process is still suspended; the job is configured and
        // owned. Assignment occurs before any thread is resumed.
        let assigned = unsafe { AssignProcessToJobObject(job.0, process.0) };
        if assigned == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(containment_error());
        }
        drop(process);

        let contained = ContainedChild {
            child,
            job,
            primary_thread,
            exit_status: None,
            resumed: false,
            finished: false,
        };
        Ok(contained)
    }
    fn primary_thread_handle(process_id: u32) -> io::Result<OwnedHandle> {
        // SAFETY: Thread enumeration is read-only and the snapshot handle is
        // wrapped immediately. The process remains suspended during setup.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return Err(containment_error());
        }
        let snapshot = OwnedHandle(snapshot);
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..THREADENTRY32::default()
        };
        // SAFETY: `entry` is initialized with its required size and is writable.
        let mut found = unsafe { Thread32First(snapshot.0, &mut entry) };
        if found == 0 {
            return Err(containment_error());
        }
        let mut thread_id = None;
        loop {
            if entry.th32OwnerProcessID == process_id {
                if thread_id.replace(entry.th32ThreadID).is_some() {
                    return Err(containment_error());
                }
            }
            // SAFETY: `entry` remains a writable THREADENTRY32 with dwSize set.
            found = unsafe { Thread32Next(snapshot.0, &mut entry) };
            if found == 0 {
                // Accept the enumeration only when Toolhelp reports the
                // documented end-of-snapshot condition. A partial snapshot
                // must not be mistaken for proof of a single primary thread.
                // SAFETY: GetLastError reads the immediately preceding
                // Thread32Next result on this thread.
                if unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
                    return Err(containment_error());
                }
                break;
            }
        }
        let thread_id = thread_id.ok_or_else(containment_error)?;
        // SAFETY: `thread_id` was observed as the only thread owned by the
        // still-suspended child. The handle grants only suspend/resume access.
        let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_id) };
        if thread.is_null() || thread == INVALID_HANDLE_VALUE {
            return Err(containment_error());
        }
        Ok(OwnedHandle(thread))
    }
    pub(super) fn replace_file_write_through(source: &Path, destination: &Path) -> io::Result<()> {
        let source = path_to_windows_string(source)?;
        let destination = path_to_windows_string(destination)?;
        // SAFETY: Both input buffers are owned, NUL-terminated UTF-16 strings
        // that remain alive for the synchronous MoveFileExW call. The flags
        // request same-volume replacement with write-through; COPY_ALLOWED is
        // deliberately omitted so a non-atomic copy/delete fallback cannot run.
        let result = unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if result == 0 {
            return Err(redacted_error());
        }
        Ok(())
    }
    fn path_to_windows_string(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows filesystem path is invalid",
            ));
        }
        wide.push(0);
        Ok(wide)
    }
    pub(super) fn current_logon_sid() -> io::Result<LogonSid> {
        let mut token = ptr::null_mut();
        // SAFETY: GetCurrentProcess returns a pseudo-handle valid for this call;
        // `token` is a valid writable HANDLE slot.
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if opened == 0 || token.is_null() || token == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        let token = OwnedHandle(token);

        let mut required = 0_u32;
        // SAFETY: The null buffer and zero length are the documented sizing
        // query; `required` is a valid writable output pointer.
        let queried = unsafe {
            GetTokenInformation(token.0, TokenLogonSid, ptr::null_mut(), 0, &mut required)
        };
        // SAFETY: GetLastError reads the calling thread's last Win32 error from
        // the immediately preceding GetTokenInformation sizing query.
        let query_error = unsafe { GetLastError() };
        if queried != 0
            || query_error != ERROR_INSUFFICIENT_BUFFER
            || required == 0
            || required as usize > MAX_TOKEN_INFO_BYTES
        {
            return Err(redacted_error());
        }

        let mut information = vec![0_u8; required as usize];
        let mut returned = 0_u32;
        // SAFETY: `information` has `required` writable bytes and `returned` is
        // a valid output slot. The token remains owned for the call.
        let fetched = unsafe {
            GetTokenInformation(
                token.0,
                TokenLogonSid,
                information.as_mut_ptr().cast(),
                required,
                &mut returned,
            )
        };
        if fetched == 0 || returned == 0 || returned as usize > information.len() {
            return Err(redacted_error());
        }

        let actual = returned as usize;
        let groups_offset = offset_of!(TOKEN_GROUPS, Groups);
        let first_group_end = groups_offset
            .checked_add(size_of::<SID_AND_ATTRIBUTES>())
            .ok_or_else(redacted_error)?;
        if actual < first_group_end {
            return Err(redacted_error());
        }

        // SAFETY: `actual >= first_group_end` proves the GroupCount and first
        // SID_AND_ATTRIBUTES are fully within the initialized buffer.
        let group_count = unsafe { ptr::read_unaligned(information.as_ptr().cast::<u32>()) };
        if group_count != 1 {
            return Err(redacted_error());
        }
        // SAFETY: The checked offset and size above prove this entry is in-bounds.
        let entry = unsafe {
            ptr::read_unaligned(
                information
                    .as_ptr()
                    .add(groups_offset)
                    .cast::<SID_AND_ATTRIBUTES>(),
            )
        };
        if entry.Attributes & SE_GROUP_LOGON_ID != SE_GROUP_LOGON_ID || entry.Sid.is_null() {
            return Err(redacted_error());
        }

        let buffer_start = information.as_ptr() as usize;
        let buffer_end = buffer_start
            .checked_add(actual)
            .ok_or_else(redacted_error)?;
        let sid_start = entry.Sid as usize;
        if sid_start < buffer_start || sid_start >= buffer_end {
            return Err(redacted_error());
        }
        let sid_offset = sid_start - buffer_start;
        if actual - sid_offset < SID_HEADER_BYTES {
            return Err(redacted_error());
        }
        // SAFETY: The pointer was proven to start within the buffer and the
        // SID header length is checked before this bounded slice is formed.
        let header = unsafe { slice::from_raw_parts(entry.Sid.cast::<u8>(), SID_HEADER_BYTES) };
        if header[0] != 1 || header[1] > 15 {
            return Err(redacted_error());
        }
        let sid_len = SID_HEADER_BYTES + usize::from(header[1]) * size_of::<u32>();
        if actual - sid_offset < sid_len {
            return Err(redacted_error());
        }
        // SAFETY: The complete SID extent is now verified to lie in the
        // initialized token-information buffer; copy it before the buffer drops.
        let sid_bytes = unsafe { slice::from_raw_parts(entry.Sid.cast::<u8>(), sid_len) };
        let authority = sid_bytes[2..8]
            .iter()
            .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte));
        let (subauthority_chunks, _) = sid_bytes[8..].as_chunks::<4>();
        let subauthorities = subauthority_chunks
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect::<Vec<_>>();
        let canonical = format_sid(authority, &subauthorities);
        if parse_canonical_sid(&canonical).is_none() {
            return Err(redacted_error());
        }
        Ok(LogonSid(canonical))
    }
    pub(super) fn current_user_sid() -> io::Result<UserSid> {
        let mut token = ptr::null_mut();
        // SAFETY: GetCurrentProcess returns a pseudo-handle valid for this call;
        // `token` is a valid writable HANDLE slot.
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if opened == 0 || token.is_null() || token == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        let token = OwnedHandle(token);

        let mut required = 0_u32;
        // SAFETY: The null buffer and zero length are the documented sizing
        // query; `required` is a valid writable output pointer.
        let queried =
            unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut required) };
        // SAFETY: GetLastError reads the calling thread's last Win32 error from
        // the immediately preceding GetTokenInformation sizing query.
        let query_error = unsafe { GetLastError() };
        if queried != 0
            || query_error != ERROR_INSUFFICIENT_BUFFER
            || required == 0
            || required as usize > MAX_TOKEN_INFO_BYTES
        {
            return Err(redacted_error());
        }

        let mut information = vec![0_u8; required as usize];
        let mut returned = 0_u32;
        // SAFETY: `information` has `required` writable bytes and `returned` is
        // a valid output slot. The token remains owned for the call.
        let fetched = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                information.as_mut_ptr().cast(),
                required,
                &mut returned,
            )
        };
        if fetched == 0 || returned == 0 || returned as usize > information.len() {
            return Err(redacted_error());
        }

        let actual = returned as usize;
        if actual < size_of::<TOKEN_USER>() {
            return Err(redacted_error());
        }
        // SAFETY: `actual >= size_of::<TOKEN_USER>()` proves the TOKEN_USER struct
        // lies within the initialized buffer.
        let user = unsafe { ptr::read_unaligned(information.as_ptr().cast::<TOKEN_USER>()) };
        if user.User.Sid.is_null() {
            return Err(redacted_error());
        }

        let buffer_start = information.as_ptr() as usize;
        let buffer_end = buffer_start
            .checked_add(actual)
            .ok_or_else(redacted_error)?;
        let sid_start = user.User.Sid as usize;
        if sid_start < buffer_start || sid_start >= buffer_end {
            return Err(redacted_error());
        }
        let sid_offset = sid_start - buffer_start;
        if actual - sid_offset < SID_HEADER_BYTES {
            return Err(redacted_error());
        }
        // SAFETY: The pointer was proven to start within the buffer and the
        // SID header length is checked before this bounded slice is formed.
        let header =
            unsafe { slice::from_raw_parts(user.User.Sid.cast::<u8>(), SID_HEADER_BYTES) };
        if header[0] != 1 || header[1] > 15 {
            return Err(redacted_error());
        }
        let sid_len = SID_HEADER_BYTES + usize::from(header[1]) * size_of::<u32>();
        if actual - sid_offset < sid_len {
            return Err(redacted_error());
        }
        // SAFETY: The complete SID extent is verified to lie in the initialized
        // token-information buffer; copy it before the buffer drops.
        let sid_bytes = unsafe { slice::from_raw_parts(user.User.Sid.cast::<u8>(), sid_len) };
        let authority = sid_bytes[2..8]
            .iter()
            .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte));
        let (subauthority_chunks, _) = sid_bytes[8..].as_chunks::<4>();
        let subauthorities = subauthority_chunks
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect::<Vec<_>>();
        let canonical = format_sid(authority, &subauthorities);
        if parse_canonical_sid(&canonical).is_none() {
            return Err(redacted_error());
        }
        Ok(UserSid(canonical))
    }
    fn sddl_for_logon_sid(sid: &LogonSid) -> io::Result<String> {
        format_pipe_dacl(sid.as_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid logon SID"))
    }
    fn security_descriptor(sddl: &str) -> io::Result<OwnedSecurityDescriptor> {
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut descriptor = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and alive during the call;
        // `descriptor` is a valid output slot.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if converted == 0 || descriptor.is_null() {
            return Err(redacted_error());
        }
        Ok(OwnedSecurityDescriptor(descriptor))
    }
    fn local_pipe_name(name: &str) -> io::Result<String> {
        pipe_path(name)
    }
    pub(super) fn create_operator_pipe(
        name: &str,
        first_instance: bool,
    ) -> io::Result<NamedPipeServer> {
        let name = local_pipe_name(name)?;
        let sid = current_logon_sid()?;
        let sddl = sddl_for_logon_sid(&sid)?;
        let descriptor = security_descriptor(&sddl)?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let mut options = ServerOptions::new();
        options
            .access_inbound(true)
            .access_outbound(true)
            .max_instances(OPERATOR_PIPE_MAX_INSTANCES as usize)
            .reject_remote_clients(true)
            .first_pipe_instance(first_instance);

        // SAFETY: `attributes` and its security descriptor remain alive and
        // valid throughout the synchronous CreateNamedPipeW call. The descriptor
        // has the protected DACL constructed above, inheritance is disabled, and
        // Tokio takes ownership of the successful pipe handle before returning.
        unsafe {
            options.create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            )
        }
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                "Windows local operator security operation failed",
            )
        })
    }
    pub(super) fn connect_operator_pipe(name: &str) -> io::Result<NamedPipeClient> {
        let name = local_pipe_name(name)?;
        ClientOptions::new()
            .open(name)
            .map_err(|_| redacted_error())
    }
    pub(super) fn secure_current_user_directory(path: &Path) -> io::Result<()> {
        set_private_path_dacl(path, true)
    }
    pub(super) fn secure_current_user_file(path: &Path) -> io::Result<()> {
        set_private_path_dacl(path, false)
    }
    fn set_private_path_dacl(path: &Path, inherit_to_children: bool) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;

        // OWNER RIGHTS survives logon-session changes; a TokenLogonSid would
        // strand this persistent directory after the user signs out.
        let sddl = if inherit_to_children {
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)"
        } else {
            "D:P(A;;FA;;;SY)(A;;FA;;;OW)"
        };
        let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut descriptor = ptr::null_mut();
        // SAFETY: `sddl_wide` is a valid NUL-terminated UTF-16 SDDL string and
        // `descriptor` is an initialized out-pointer owned by LocalFree below.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
            || descriptor.is_null()
        {
            return Err(redacted_error());
        }
        let descriptor = OwnedSecurityDescriptor(descriptor);
        let mut dacl_present = 0;
        let mut dacl = ptr::null_mut();
        let mut dacl_defaulted = 0;
        // SAFETY: The descriptor is valid and owned above; the output pointers are
        // initialized and remain valid for the duration of this call.
        if unsafe {
            GetSecurityDescriptorDacl(
                descriptor.0,
                &mut dacl_present,
                &mut dacl,
                &mut dacl_defaulted,
            )
        } == 0
            || dacl_present == 0
            || dacl.is_null()
        {
            return Err(redacted_error());
        }
        let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `path_wide` is NUL-terminated; `dacl` points into the live
        // security descriptor. Null owner/group/SACL arguments preserve them.
        let result = unsafe {
            SetNamedSecurityInfoW(
                path_wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null(),
            )
        };
        if result != 0 {
            return Err(redacted_error());
        }
        Ok(())
    }
