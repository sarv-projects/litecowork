    impl Drop for OwnedSecurityDescriptor {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: ConvertStringSecurityDescriptorToSecurityDescriptorW
                // allocates this descriptor with LocalAlloc, so LocalFree owns it.
                unsafe { LocalFree(self.0) };
            }
        }
    }
    fn redacted_error() -> io::Error {
        io::Error::other("Windows local operator security operation failed")
    }
    fn containment_error() -> io::Error {
        io::Error::other("Windows process containment setup failed")
    }
    fn read_agent_process_details(
        process: HANDLE,
        process_id: u32,
    ) -> io::Result<super::AgentProcessDetails> {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: `process` is a borrowed process handle and each FILETIME pointer
        // names a writable, correctly aligned output value.
        if unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) }
            == 0
        {
            return Err(redacted_error());
        }
        let creation_filetime =
            (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        if creation_filetime == 0 {
            return Err(redacted_error());
        }

        let mut image = vec![0_u16; 32_768];
        let mut image_length = image.len() as u32;
        // SAFETY: `image` has `image_length` writable UTF-16 units and the handle
        // grants limited query access. The API writes no more than that length.
        if unsafe { QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut image_length) }
            == 0
            || image_length == 0
            || image_length as usize > image.len()
        {
            return Err(redacted_error());
        }
        let executable_path = std::path::PathBuf::from(
            String::from_utf16(&image[..image_length as usize]).map_err(|_| redacted_error())?,
        );
        if !executable_path.is_absolute() {
            return Err(redacted_error());
        }

        let mut token = ptr::null_mut();
        // SAFETY: `process` is a borrowed handle and `token` is a writable output slot.
        let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
        if opened == 0 || token.is_null() || token == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        let token = OwnedHandle(token);
        let mut required = 0_u32;
        // SAFETY: Null output buffer and zero length are the documented sizing query.
        let queried =
            unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut required) };
        // SAFETY: Capture the error from the immediately preceding sizing query.
        let query_error = unsafe { GetLastError() };
        if queried != 0
            || query_error != ERROR_INSUFFICIENT_BUFFER
            || required == 0
            || required as usize > MAX_TOKEN_INFO_BYTES
        {
            return Err(redacted_error());
        }
        let word_count = (required as usize).div_ceil(size_of::<usize>());
        let mut information = vec![0_usize; word_count];
        let mut returned = 0_u32;
        // SAFETY: `information` is suitably aligned and has at least `required`
        // writable bytes. The token remains owned through the call.
        let fetched = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                information.as_mut_ptr().cast(),
                required,
                &mut returned,
            )
        };
        let information_start = information.as_ptr() as usize;
        let information_end = information_start
            .checked_add(returned as usize)
            .ok_or_else(redacted_error)?;
        if fetched == 0
            || returned == 0
            || returned > required
            || (returned as usize) < size_of::<TOKEN_USER>()
        {
            return Err(redacted_error());
        }
        // SAFETY: `returned` includes at least the TOKEN_USER header, and the
        // queried API returned that structure in this aligned buffer.
        let token_user = unsafe { ptr::read_unaligned(information.as_ptr().cast::<TOKEN_USER>()) };
        if token_user.User.Sid.is_null() || unsafe { IsValidSid(token_user.User.Sid) } == 0 {
            return Err(redacted_error());
        }
        let sid_length = unsafe { GetLengthSid(token_user.User.Sid) } as usize;
        let sid_start = token_user.User.Sid as usize;
        let sid_end = sid_start
            .checked_add(sid_length)
            .ok_or_else(redacted_error)?;
        if sid_length == 0 || sid_end > information_end || sid_start < information_start {
            return Err(redacted_error());
        }
        // SAFETY: SID bounds above prove this exact byte slice lies inside the
        // initialized GetTokenInformation output buffer.
        let owner_sid = unsafe {
            std::slice::from_raw_parts(token_user.User.Sid.cast::<u8>(), sid_length).to_vec()
        };
        Ok(super::AgentProcessDetails {
            process_id,
            creation_filetime,
            owner_sid,
            executable_path,
        })
    }
    pub(super) fn contained_child_process_details(
        child: &ContainedChild,
    ) -> io::Result<super::AgentProcessDetails> {
        use std::os::windows::io::AsRawHandle;
        read_agent_process_details(child.child.as_raw_handle().cast(), child.id())
    }
    pub(super) fn agent_process_details(
        process_id: u32,
    ) -> io::Result<Option<super::AgentProcessDetails>> {
        // SAFETY: A PID is only a lookup key here. The returned handle is used to
        // compare its creation time, image and owner before any action is considered.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
        if process.is_null() || process == INVALID_HANDLE_VALUE {
            // SAFETY: Read the error from the immediately preceding OpenProcess call.
            let error = unsafe { GetLastError() };
            if error == ERROR_INVALID_PARAMETER {
                return Ok(None);
            }
            return Err(redacted_error());
        }
        let process = OwnedHandle(process);
        read_agent_process_details(process.0, process_id).map(Some)
    }
    fn relative_create_error(status: i32) -> io::Error {
        if status == STATUS_OBJECT_NAME_COLLISION || status == STATUS_OBJECT_NAME_EXISTS {
            io::Error::new(io::ErrorKind::AlreadyExists, "staging entry already exists")
        } else {
            redacted_error()
        }
    }
    pub(super) fn open_directory_path_without_reparse(
        path: &Path,
    ) -> io::Result<VerifiedDirectory> {
        open_directory_path_without_reparse_impl(path, false)
    }
    pub(super) fn open_directory_path_without_reparse_with_read_control(
        path: &Path,
    ) -> io::Result<VerifiedDirectory> {
        open_directory_path_without_reparse_impl(path, true)
    }
    fn open_directory_path_without_reparse_impl(
        path: &Path,
        include_read_control: bool,
    ) -> io::Result<VerifiedDirectory> {
        let (drive_root, extended_drive_root, components) = split_local_drive_path(path)?;
        // SAFETY: `drive_root` is a validated, NUL-terminated UTF-16 drive-root string.
        let drive_type = unsafe { GetDriveTypeW(drive_root.as_ptr()) };
        if !matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE) {
            return Err(redacted_error());
        }
        // SAFETY: `extended_drive_root` is a validated, NUL-terminated local-drive root;
        // `CreateFileW` returns a new handle or `INVALID_HANDLE_VALUE`.
        let root = unsafe {
            CreateFileW(
                extended_drive_root.as_ptr(),
                FILE_LIST_DIRECTORY
                    | FILE_READ_ATTRIBUTES
                    | if include_read_control {
                        READ_CONTROL
                    } else {
                        0
                    },
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if root.is_null() || root == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        let mut current = OwnedHandle(root);
        validate_directory_handle(&current)?;
        for component in components {
            let next = open_child_directory(&current, &component, include_read_control)?;
            validate_directory_handle(&next)?;
            current = next;
        }
        let identity = directory_identity(&current)?;
        // Try to acquire only the directory rights needed for atomic replacement. This is
        // a second handle opened from the already verified object identity; if the user's
        // ACL denies those rights, ordinary read-only use remains available and replacement
        // reports unsupported before it stages any bytes.
        let replacement_handle = open_directory_for_replacement(&current, identity).ok();
        Ok(VerifiedDirectory {
            _handle: current,
            _replacement_handle: replacement_handle,
            identity,
        })
    }
    pub(super) fn windows_absolute_paths_overlap(left: &Path, right: &Path) -> io::Result<bool> {
        let left_directory = open_directory_path_without_reparse(left)?;
        let right_directory = open_directory_path_without_reparse(right)?;
        let left_final_path = final_volume_guid_path(&left_directory._handle)?;
        let right_final_path = final_volume_guid_path(&right_directory._handle)?;
        canonical_volume_paths_overlap(&left_final_path, &right_final_path)
    }
    fn final_volume_guid_path(handle: &OwnedHandle) -> io::Result<Vec<u16>> {
        let mut buffer = vec![0u16; 32_768];
        // SAFETY: the owned handle is live and `buffer` is writable for its full capacity.
        // The flags request a normalized final path on the canonical volume-GUID namespace.
        let written = unsafe {
            GetFinalPathNameByHandleW(
                handle.0,
                buffer.as_mut_ptr(),
                u32::try_from(buffer.len()).map_err(|_| redacted_error())?,
                FILE_NAME_NORMALIZED | VOLUME_NAME_GUID,
            )
        };
        if written == 0 || written as usize >= buffer.len() {
            return Err(redacted_error());
        }
        buffer.truncate(written as usize);
        if buffer.contains(&0) || String::from_utf16(&buffer).is_err() {
            return Err(redacted_error());
        }
        Ok(buffer)
    }
    fn canonical_volume_paths_overlap(left: &[u16], right: &[u16]) -> io::Result<bool> {
        let (left_volume, left_components) = split_volume_guid_final_path(left)?;
        let (right_volume, right_components) = split_volume_guid_final_path(right)?;
        if !ordinal_case_insensitive_equal(left_volume, right_volume)? {
            return Ok(false);
        }
        let common_len = left_components.len().min(right_components.len());
        for index in 0..common_len {
            if !ordinal_case_insensitive_equal(left_components[index], right_components[index])? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    #[cfg(test)]
    pub(super) fn test_canonical_volume_paths_overlap(left: &str, right: &str) -> io::Result<bool> {
        canonical_volume_paths_overlap(
            &left.encode_utf16().collect::<Vec<_>>(),
            &right.encode_utf16().collect::<Vec<_>>(),
        )
    }
    fn split_volume_guid_final_path(path: &[u16]) -> io::Result<(&[u16], Vec<&[u16]>)> {
        let prefix: Vec<u16> = r"\\?\Volume{".encode_utf16().collect();
        if path.len() <= prefix.len()
            || !ordinal_case_insensitive_equal(&path[..prefix.len()], &prefix)?
        {
            return Err(redacted_error());
        }
        const GUID_UNITS: usize = 36;
        let volume_end = prefix
            .len()
            .checked_add(GUID_UNITS + 1)
            .ok_or_else(redacted_error)?;
        if path.len() <= volume_end
            || path[volume_end - 1] != b'}' as u16
            || path[volume_end] != b'\\' as u16
        {
            return Err(redacted_error());
        }
        for (index, unit) in path[prefix.len()..prefix.len() + GUID_UNITS]
            .iter()
            .copied()
            .enumerate()
        {
            let is_separator = matches!(index, 8 | 13 | 18 | 23);
            if (is_separator && unit != b'-' as u16)
                || (!is_separator && !u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_hexdigit()))
            {
                return Err(redacted_error());
            }
        }
        let volume = &path[..volume_end];
        let mut components = Vec::new();
        let mut start = volume_end + 1;
        for index in start..=path.len() {
            if index == path.len() || path[index] == b'\\' as u16 {
                if index > start {
                    components.push(&path[start..index]);
                } else if index < path.len() {
                    return Err(redacted_error());
                }
                start = index + 1;
            }
        }
        Ok((volume, components))
    }
    fn ordinal_case_insensitive_equal(left: &[u16], right: &[u16]) -> io::Result<bool> {
        let left_len = i32::try_from(left.len()).map_err(|_| redacted_error())?;
        let right_len = i32::try_from(right.len()).map_err(|_| redacted_error())?;
        // SAFETY: both pointers address valid UTF-16 slices for the explicit positive lengths;
        // CompareStringOrdinal does not retain either pointer. The path parser rejects invalid
        // surrogate sequences before these slices are compared.
        let result =
            unsafe { CompareStringOrdinal(left.as_ptr(), left_len, right.as_ptr(), right_len, 1) };
        if result == 0 {
            return Err(redacted_error());
        }
        Ok(result == CSTR_EQUAL)
    }
    fn split_local_drive_path(path: &Path) -> io::Result<(Vec<u16>, Vec<u16>, Vec<Vec<u16>>)> {
        let path: Vec<u16> = path.as_os_str().encode_wide().collect();
        if path.len() < 3
            || path.len() > 16_896
            || !matches!(path[0], 0x0041..=0x005a | 0x0061..=0x007a)
            || path[1] != b':' as u16
            || path[2] != b'\\' as u16
            || path.contains(&0)
            || path.contains(&(b'/' as u16))
            || String::from_utf16(&path).is_err()
            || (path.len() > 3 && path.last() == Some(&(b'\\' as u16)))
        {
            return Err(redacted_error());
        }
        let mut drive_root = path[..3].to_vec();
        drive_root.push(0);
        let mut extended_drive_root: Vec<u16> = "\\\\?\\".encode_utf16().collect();
        extended_drive_root.extend_from_slice(&path[..3]);
        extended_drive_root.push(0);

        let mut components = Vec::new();
        let mut start = 3;
        for index in 3..=path.len() {
            if index == path.len() || path[index] == b'\\' as u16 {
                let component = &path[start..index];
                if !component.is_empty() {
                    if component == [b'.' as u16]
                        || component == [b'.' as u16, b'.' as u16]
                        || component.iter().any(|unit| *unit == b':' as u16)
                    {
                        return Err(redacted_error());
                    }
                    let name = String::from_utf16(component).map_err(|_| redacted_error())?;
                    if name.ends_with(' ')
                        || name.ends_with('.')
                        || name.chars().any(|character| {
                            character.is_control()
                                || matches!(character, '<' | '>' | ':' | '"' | '|' | '?' | '*')
                        })
                    {
                        return Err(redacted_error());
                    }
                    components.push(component.to_vec());
                } else if index < path.len() {
                    return Err(redacted_error());
                }
                start = index + 1;
            }
        }
        Ok((drive_root, extended_drive_root, components))
    }
    fn open_child_directory(
        parent: &OwnedHandle,
        component: &[u16],
        include_read_control: bool,
    ) -> io::Result<OwnedHandle> {
        let byte_length = component
            .len()
            .checked_mul(size_of::<u16>())
            .and_then(|length| u16::try_from(length).ok())
            .filter(|length| *length != 0)
            .ok_or_else(redacted_error)?;
        let mut name = UNICODE_STRING {
            Length: byte_length,
            MaximumLength: byte_length,
            Buffer: component.as_ptr() as *mut u16,
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.0,
            ObjectName: &mut name,
            Attributes: OBJ_DONT_REPARSE,
            SecurityDescriptor: ptr::null(),
            SecurityQualityOfService: ptr::null(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: the parent is an owned live directory handle. `name`, object attributes,
        // and the writable status/output slots all remain valid for the synchronous call.
        // The relative name is one validated component, opened itself with no-reparse flags.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_LIST_DIRECTORY
                    | FILE_READ_ATTRIBUTES
                    | if include_read_control {
                        READ_CONTROL
                    } else {
                        0
                    },
                &attributes,
                &mut io_status,
                ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_OPEN,
                FILE_OPEN_REPARSE_POINT,
                ptr::null(),
                0,
            )
        };
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        Ok(OwnedHandle(handle))
    }
    pub(super) fn supports_durable_handle_relative_replace(root: &OwnedHandle) -> io::Result<bool> {
        let mut file_system_name = [0u16; 64];
        // SAFETY: `root` is a live directory handle; optional volume name and metadata
        // outputs are intentionally omitted, and the filesystem-name buffer is writable.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                root.0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                file_system_name.as_mut_ptr(),
                file_system_name.len() as u32,
            )
        };
        if ok == 0 {
            return Err(redacted_error());
        }
        let length = file_system_name
            .iter()
            .position(|unit| *unit == 0)
            .ok_or_else(redacted_error)?;
        let name = String::from_utf16(&file_system_name[..length]).map_err(|_| redacted_error())?;
        Ok(name.eq_ignore_ascii_case("NTFS"))
    }
    pub(super) fn open_regular_file_beneath(
        root: &OwnedHandle,
        path: &Path,
        require_delete: bool,
    ) -> io::Result<std::fs::File> {
        let components = validate_relative_file_path(path)?;
        let mut current = root;
        let mut opened_directories = Vec::with_capacity(components.len().saturating_sub(1));
        for component in &components[..components.len() - 1] {
            let next = open_child_directory(current, component, false)
                .map_err(|_| unsafe_target_error())?;
            validate_directory_handle(&next).map_err(|_| unsafe_target_error())?;
            opened_directories.push(next);
            current = opened_directories.last().expect("just pushed directory");
        }
        let file = open_child_regular_file(
            current,
            components.last().ok_or_else(invalid_relative_path_error)?,
            require_delete,
        )?;
        Ok(into_std_file(file))
    }
    fn open_child_regular_file(
        parent: &OwnedHandle,
        component: &[u16],
        require_delete: bool,
    ) -> io::Result<OwnedHandle> {
        let byte_length = component
            .len()
            .checked_mul(size_of::<u16>())
            .and_then(|length| u16::try_from(length).ok())
            .filter(|length| *length != 0)
            .ok_or_else(invalid_relative_path_error)?;
        let mut name = UNICODE_STRING {
            Length: byte_length,
            MaximumLength: byte_length,
            Buffer: component.as_ptr() as *mut u16,
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.0,
            ObjectName: &mut name,
            Attributes: OBJ_DONT_REPARSE,
            SecurityDescriptor: ptr::null_mut(),
            SecurityQualityOfService: ptr::null_mut(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();
        let desired_access = if require_delete {
            GENERIC_READ | READ_CONTROL | FILE_READ_ATTRIBUTES | DELETE | SYNCHRONIZE
        } else {
            GENERIC_READ | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE
        };
        let share_mode = if require_delete {
            FILE_SHARE_READ | FILE_SHARE_DELETE
        } else {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        };
        // SAFETY: parent is a live directory handle, component is exactly one validated
        // UTF-16 component, and the output handles/status block are writable and aligned.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                desired_access,
                &attributes,
                &mut io_status,
                ptr::null(),
                0,
                share_mode,
                FILE_OPEN,
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                ptr::null(),
                0,
            )
        };
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        let opened = OwnedHandle(handle);
        let mut attributes = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: `opened` is a live handle and `attributes` is a writable output buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                opened.0,
                FileAttributeTagInfo,
                (&mut attributes as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        } == 0
        {
            return Err(redacted_error());
        }
        if attributes.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            != 0
        {
            return Err(unsafe_target_error());
        }
        if attributes.FileAttributes & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_ENCRYPTED) != 0 {
            return Err(unsupported_metadata_error());
        }
        const PRESERVED_ATTRIBUTES: u32 = FILE_ATTRIBUTE_NORMAL
            | FILE_ATTRIBUTE_ARCHIVE
            | FILE_ATTRIBUTE_HIDDEN
            | FILE_ATTRIBUTE_SYSTEM
            | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
        if attributes.FileAttributes & !PRESERVED_ATTRIBUTES != 0 {
            return Err(unsupported_metadata_error());
        }
        if attributes.FileAttributes & FILE_ATTRIBUTE_NORMAL != 0
            && attributes.FileAttributes & !FILE_ATTRIBUTE_NORMAL != 0
        {
            return Err(unsupported_metadata_error());
        }
        let mut standard = FILE_STANDARD_INFO::default();
        // SAFETY: `opened` is a live handle and `standard` is a writable output buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                opened.0,
                FileStandardInfo,
                (&mut standard as *mut FILE_STANDARD_INFO).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        } == 0
        {
            return Err(redacted_error());
        }
        if standard.Directory || standard.NumberOfLinks != 1 {
            return Err(unsafe_target_error());
        }
        if !has_only_default_data_stream(&opened)? {
            return Err(unsupported_metadata_error());
        }
        Ok(opened)
    }
    fn has_only_default_data_stream(handle: &OwnedHandle) -> io::Result<bool> {
        let mut buffer = vec![0usize; (64usize * 1024).div_ceil(size_of::<usize>())];
        let byte_length = buffer
            .len()
            .checked_mul(size_of::<usize>())
            .and_then(|length| u32::try_from(length).ok())
            .ok_or_else(unsupported_metadata_error)?;
        // SAFETY: `buffer` is word-aligned and large enough for a bounded stream-info list.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                byte_length,
            )
        };
        if ok == 0 {
            return Err(unsupported_metadata_error());
        }
        let raw = buffer.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        let mut stream_count = 0usize;
        loop {
            let header_length = offset_of!(FILE_STREAM_INFO, StreamName);
            if offset
                .checked_add(header_length)
                .is_none_or(|end| end > byte_length as usize)
            {
                return Err(unsupported_metadata_error());
            }
            // SAFETY: the loop bounds above prove the fixed fields fit in the query buffer.
            let (next_offset, name_bytes) = unsafe {
                let info = raw.add(offset).cast::<FILE_STREAM_INFO>();
                (
                    ptr::addr_of!((*info).NextEntryOffset).read_unaligned(),
                    ptr::addr_of!((*info).StreamNameLength).read_unaligned() as usize,
                )
            };
            if name_bytes % size_of::<u16>() != 0
                || offset
                    .checked_add(header_length)
                    .and_then(|start| start.checked_add(name_bytes))
                    .is_none_or(|end| end > byte_length as usize)
            {
                return Err(unsupported_metadata_error());
            }
            // SAFETY: the validated name range is inside the same buffer and each u16 is
            // properly aligned relative to the FILE_STREAM_INFO header.
            let stream_name = unsafe {
                let info = raw.add(offset).cast::<FILE_STREAM_INFO>();
                let name = ptr::addr_of!((*info).StreamName).cast::<u16>();
                slice::from_raw_parts(name, name_bytes / size_of::<u16>())
            };
            let stream_name =
                String::from_utf16(stream_name).map_err(|_| unsupported_metadata_error())?;
            if stream_name != "::$DATA" {
                return Ok(false);
            }
            stream_count += 1;
            if next_offset == 0 {
                break;
            }
            if (next_offset as usize) < header_length + name_bytes {
                return Err(unsupported_metadata_error());
            }
            offset = offset
                .checked_add(next_offset as usize)
                .filter(|next| *next < byte_length as usize)
                .ok_or_else(unsupported_metadata_error)?;
        }
        Ok(stream_count == 1)
    }
    pub(super) fn create_new_replacement_file_beneath(
        root: &OwnedHandle,
        path: &Path,
    ) -> io::Result<std::fs::File> {
        let components = validate_relative_file_path(path)?;
        let mut current = root;
        let mut opened_directories = Vec::with_capacity(components.len().saturating_sub(1));
        for component in &components[..components.len() - 1] {
            let next = open_child_directory(current, component, false)?;
            validate_directory_handle(&next)?;
            opened_directories.push(next);
            current = opened_directories.last().expect("just pushed directory");
        }
        let file = create_child_replacement_file(
            current,
            components.last().ok_or_else(invalid_relative_path_error)?,
        )?;
        Ok(into_std_file(file))
    }
    fn create_child_replacement_file(
        parent: &OwnedHandle,
        component: &[u16],
    ) -> io::Result<OwnedHandle> {
        let security = security_descriptor("D:P(A;;FA;;;SY)(A;;FA;;;OW)")?;
        let byte_length = component
            .len()
            .checked_mul(size_of::<u16>())
            .and_then(|length| u16::try_from(length).ok())
            .filter(|length| *length != 0)
            .ok_or_else(invalid_relative_path_error)?;
        let mut name = UNICODE_STRING {
            Length: byte_length,
            MaximumLength: byte_length,
            Buffer: component.as_ptr() as *mut u16,
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.0,
            ObjectName: &mut name,
            Attributes: OBJ_DONT_REPARSE,
            SecurityDescriptor: security.0.cast(),
            SecurityQualityOfService: ptr::null_mut(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: the parent and component remain live for this synchronous create. CREATE
        // prevents clobbering a prior recovery temp; both NT options prohibit reparse traversal
        // and request write-through for file and NTFS rename metadata.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                GENERIC_READ
                    | GENERIC_WRITE
                    | READ_CONTROL
                    | WRITE_DAC
                    | WRITE_OWNER
                    | DELETE
                    | SYNCHRONIZE,
                &attributes,
                &mut io_status,
                ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                FILE_CREATE,
                FILE_NON_DIRECTORY_FILE
                    | FILE_OPEN_REPARSE_POINT
                    | FILE_SYNCHRONOUS_IO_NONALERT
                    | FILE_WRITE_THROUGH,
                ptr::null(),
                0,
            )
        };
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(relative_create_error(status));
        }
        Ok(OwnedHandle(handle))
    }
    pub(super) fn copy_replacement_metadata(
        source: &std::fs::File,
        destination: &std::fs::File,
    ) -> io::Result<()> {
        let source = std::os::windows::io::AsRawHandle::as_raw_handle(source) as HANDLE;
        let destination = std::os::windows::io::AsRawHandle::as_raw_handle(destination) as HANDLE;
        let mut owner = ptr::null_mut();
        let mut group = ptr::null_mut();
        let mut dacl = ptr::null_mut();
        let mut descriptor = ptr::null_mut();
        // SAFETY: source is a live file handle and all output slots are writable; the
        // returned descriptor is released below with LocalFree.
        let status = unsafe {
            GetSecurityInfo(
                source,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                &mut group,
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != 0
            || descriptor.is_null()
            || owner.is_null()
            || group.is_null()
            || dacl.is_null()
        {
            return Err(unsupported_metadata_error());
        }
        let descriptor = OwnedSecurityDescriptor(descriptor);
        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: `descriptor` remains live and both control outputs are writable.
        if unsafe { GetSecurityDescriptorControl(descriptor.0.cast(), &mut control, &mut revision) }
            == 0
        {
            return Err(unsupported_metadata_error());
        }
        let dacl_flags = if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        // SAFETY: destination is live, security values point into the retained descriptor,
        // and the owner-created temp was opened with WRITE_DAC and WRITE_OWNER.
        if unsafe {
            SetSecurityInfo(
                destination,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | GROUP_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | dacl_flags,
                owner,
                group,
                dacl,
                ptr::null_mut(),
            )
        } != 0
        {
            return Err(unsupported_metadata_error());
        }
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: source is a live file handle and `basic` is a writable output buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                source,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
        {
            return Err(unsupported_metadata_error());
        }
        const PRESERVED_ATTRIBUTES: u32 = FILE_ATTRIBUTE_NORMAL
            | FILE_ATTRIBUTE_ARCHIVE
            | FILE_ATTRIBUTE_HIDDEN
            | FILE_ATTRIBUTE_SYSTEM
            | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
        if basic.FileAttributes & !PRESERVED_ATTRIBUTES != 0 {
            return Err(unsupported_metadata_error());
        }
        if basic.FileAttributes & FILE_ATTRIBUTE_NORMAL != 0
            && basic.FileAttributes & !FILE_ATTRIBUTE_NORMAL != 0
        {
            return Err(unsupported_metadata_error());
        }
        // Keep the ordinary create/write timestamps of the replacement; preserve only the
        // supported DOS attributes that affect visibility and indexing.
        basic.CreationTime = 0;
        basic.LastAccessTime = 0;
        basic.LastWriteTime = 0;
        basic.ChangeTime = 0;
        if basic.FileAttributes & PRESERVED_ATTRIBUTES == 0 {
            basic.FileAttributes = FILE_ATTRIBUTE_NORMAL;
        } else {
            basic.FileAttributes &= PRESERVED_ATTRIBUTES;
        }
        // SAFETY: destination is a live writable replacement handle and `basic` has the
        // correctly sized FILE_BASIC_INFO layout returned by the OS above.
        if unsafe {
            SetFileInformationByHandle(
                destination,
                FileBasicInfo,
                (&basic as *const FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
        {
            return Err(unsupported_metadata_error());
        }
        Ok(())
    }
    pub(super) fn replace_open_file_beneath(
        root: &OwnedHandle,
        expected_identity: DirectoryIdentity,
        source: &std::fs::File,
        path: &Path,
    ) -> io::Result<()> {
        // The dedicated root handle was opened from the identity-checked directory at
        // selection time with only traversal/read-attribute rights. The filesystem performs
        // its relative destination open with the caller's normal write checks.
        validate_directory_handle(root)?;
        let identity = directory_identity(root)?;
        if identity != expected_identity {
            return Err(redacted_error());
        }
        let components = validate_relative_file_path(path)?;
        let mut current = root;
        let mut opened_directories = Vec::with_capacity(components.len().saturating_sub(1));
        for component in &components[..components.len() - 1] {
            let next = open_child_directory_for_replacement(current, component)?;
            validate_directory_handle(&next)?;
            opened_directories.push(next);
            current = opened_directories.last().expect("just pushed directory");
        }
        let leaf = components.last().ok_or_else(invalid_relative_path_error)?;
        let file_name_bytes = leaf
            .len()
            .checked_mul(size_of::<u16>())
            .and_then(|length| u32::try_from(length).ok())
            .ok_or_else(invalid_relative_path_error)?;
        let header_length = offset_of!(FILE_RENAME_INFORMATION, FileName);
        let total_length = size_of::<FILE_RENAME_INFORMATION>()
            .checked_add(file_name_bytes as usize)
            .ok_or_else(invalid_relative_path_error)?;
        let word_count = total_length.div_ceil(size_of::<usize>());
        let mut buffer = vec![0usize; word_count];
        let raw_buffer = buffer.as_mut_ptr().cast::<u8>();
        // SAFETY: `buffer` is pointer-aligned and large enough for the native rename header
        // plus all UTF-16 name bytes; each field is written unaligned within storage.
        unsafe {
            let info = raw_buffer.cast::<FILE_RENAME_INFORMATION>();
            ptr::addr_of_mut!((*info).Anonymous).write_unaligned(FILE_RENAME_INFORMATION_0 {
                Flags: FILE_RENAME_REPLACE_IF_EXISTS,
            });
            ptr::addr_of_mut!((*info).RootDirectory).write_unaligned(current.0);
            ptr::addr_of_mut!((*info).FileNameLength).write_unaligned(file_name_bytes);
            ptr::copy_nonoverlapping(
                leaf.as_ptr().cast::<u8>(),
                raw_buffer.add(header_length),
                file_name_bytes as usize,
            );
        }
        let source = std::os::windows::io::AsRawHandle::as_raw_handle(source) as HANDLE;
        let mut io_status = IO_STATUS_BLOCK::default();
        // SAFETY: source has DELETE access, current is a verified traversable parent handle,
        // the rename buffer is aligned/bounded, and io_status is writable for the call.
        let status = unsafe {
            NtSetInformationFile(
                source,
                &mut io_status,
                raw_buffer.cast(),
                u32::try_from(total_length).map_err(|_| invalid_relative_path_error())?,
                FileRenameInformationEx,
            )
        };
        if status < 0 {
            return Err(redacted_error());
        }
        Ok(())
    }
    fn open_directory_for_replacement(
        root: &OwnedHandle,
        expected_identity: DirectoryIdentity,
    ) -> io::Result<OwnedHandle> {
        let mut path = final_volume_guid_path(root)?;
        path.push(0);
        // SAFETY: `path` is a canonical volume-GUID path derived from the verified root
        // handle and is NUL terminated; CreateFileW returns an owned handle or failure.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        let reopened = OwnedHandle(handle);
        validate_directory_handle(&reopened)?;
        if directory_identity(&reopened)? != expected_identity {
            return Err(redacted_error());
        }
        Ok(reopened)
    }
    fn open_child_directory_for_replacement(
        parent: &OwnedHandle,
        component: &[u16],
    ) -> io::Result<OwnedHandle> {
        let byte_length = component
            .len()
            .checked_mul(size_of::<u16>())
            .and_then(|length| u16::try_from(length).ok())
            .filter(|length| *length != 0)
            .ok_or_else(invalid_relative_path_error)?;
        let mut name = UNICODE_STRING {
            Length: byte_length,
            MaximumLength: byte_length,
            Buffer: component.as_ptr() as *mut u16,
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.0,
            ObjectName: &mut name,
            Attributes: OBJ_DONT_REPARSE,
            SecurityDescriptor: ptr::null_mut(),
            SecurityQualityOfService: ptr::null_mut(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: parent is a verified live directory, component is exactly one validated
        // UTF-16 component, and all NT structures/outputs remain valid for the call.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                &attributes,
                &mut io_status,
                ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_OPEN,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                ptr::null(),
                0,
            )
        };
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(redacted_error());
        }
        Ok(OwnedHandle(handle))
    }
    fn into_std_file(handle: OwnedHandle) -> std::fs::File {
        let raw = handle.0;
        std::mem::forget(handle);
        // SAFETY: ownership of the unique live HANDLE is transferred to File.
        unsafe { <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(raw) }
    }
    fn invalid_relative_path_error() -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid handle-relative file path",
        )
    }
    fn unsafe_target_error() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "unsafe file replacement target")
    }
    fn unsupported_metadata_error() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "file metadata cannot be preserved",
        )
    }
