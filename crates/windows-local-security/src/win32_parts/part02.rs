    pub(super) fn validate_relative_file_path(path: &Path) -> io::Result<Vec<Vec<u16>>> {
        use std::path::Component;

        let mut components = Vec::new();
        let mut total_units = 0usize;
        for component in path.components() {
            let Component::Normal(name) = component else {
                return Err(redacted_error());
            };
            let encoded: Vec<u16> = name.encode_wide().collect();
            if encoded.is_empty()
                || encoded.len() > 255
                || encoded.contains(&0)
                || String::from_utf16(&encoded).is_err()
                || encoded
                    .iter()
                    .any(|unit| matches!(*unit, 0x002f | 0x005c | 0x003a) || *unit < 0x0020)
            {
                return Err(redacted_error());
            }
            let decoded = String::from_utf16(&encoded).map_err(|_| redacted_error())?;
            if decoded.ends_with([' ', '.'])
                || decoded
                    .chars()
                    .any(|character| matches!(character, '<' | '>' | '"' | '|' | '?' | '*'))
            {
                return Err(redacted_error());
            }
            total_units = total_units
                .checked_add(encoded.len())
                .and_then(|length| length.checked_add(usize::from(!components.is_empty())))
                .filter(|length| *length <= 16_896)
                .ok_or_else(redacted_error)?;
            components.push(encoded);
        }
        if components.is_empty() {
            return Err(redacted_error());
        }
        Ok(components)
    }
    fn create_child_directory(parent: &OwnedHandle, component: &[u16]) -> io::Result<OwnedHandle> {
        // Pass a protected owner/SYSTEM DACL into NtCreateFile itself so the newly
        // created directory is never temporarily exposed with the parent's ACL.
        let security = security_descriptor("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)")?;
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
            SecurityDescriptor: security.0.cast(),
            SecurityQualityOfService: ptr::null(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: the parent handle remains owned and live, the component was validated
        // as one UTF-16 path component, and all NT structures are initialized/aligned.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_LIST_DIRECTORY
                    | FILE_READ_ATTRIBUTES
                    | FILE_WRITE_ATTRIBUTES
                    | windows_sys::Win32::Storage::FileSystem::READ_CONTROL
                    | windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE,
                &attributes,
                &mut io_status,
                ptr::null(),
                FILE_ATTRIBUTE_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                ptr::null(),
                0,
            )
        };
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(relative_create_error(status));
        }
        let created = OwnedHandle(handle);
        validate_directory_handle(&created)?;
        Ok(created)
    }
    fn create_child_file(parent: &OwnedHandle, component: &[u16]) -> io::Result<OwnedHandle> {
        let security = security_descriptor("D:P(A;;FA;;;SY)(A;;FA;;;OW)")?;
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
            SecurityDescriptor: security.0.cast(),
            SecurityQualityOfService: ptr::null(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: parent and UTF-16 name are valid for this synchronous call; FILE_CREATE
        // prevents replacement/open of an existing directory entry, and both NT flags
        // prevent traversal through a reparse point.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                windows_sys::Win32::Storage::FileSystem::FILE_WRITE_DATA
                    | FILE_READ_ATTRIBUTES
                    | FILE_WRITE_ATTRIBUTES
                    | windows_sys::Win32::Storage::FileSystem::READ_CONTROL
                    | windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE,
                &attributes,
                &mut io_status,
                ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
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
    pub(super) fn mark_handle_read_only(handle: &OwnedHandle) -> io::Result<()> {
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: valid live handle and correctly sized aligned FILE_BASIC_INFO output.
        let read_ok = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if read_ok == 0 {
            return Err(redacted_error());
        }
        basic.FileAttributes |= FILE_ATTRIBUTE_READONLY;
        // SAFETY: basic was populated by the OS and only its readonly bit was changed.
        let set_ok = unsafe {
            SetFileInformationByHandle(
                handle.0,
                FileBasicInfo,
                (&basic as *const FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if set_ok == 0 {
            return Err(redacted_error());
        }
        Ok(())
    }
    pub(super) fn directory_has_protected_system_owner_dacl(
        directory: &OwnedHandle,
    ) -> io::Result<bool> {
        has_protected_system_owner_dacl(directory.0, 0x03)
    }
    pub(super) fn has_protected_system_owner_dacl(
        handle: HANDLE,
        expected_ace_flags: u8,
    ) -> io::Result<bool> {
        use windows_sys::Win32::{
            Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            Security::{
                ACL_SIZE_INFORMATION, AclSizeInformation, GetAce, GetAclInformation, GetLengthSid,
                GetSecurityDescriptorControl, IsValidSid, SE_DACL_PROTECTED,
            },
        };
        let mut dacl = ptr::null_mut();
        let mut descriptor = ptr::null_mut();
        // SAFETY: handle is a live caller-owned handle and all output slots are initialized. The returned
        // security descriptor is released with LocalFree below; the DACL points within it.
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 || descriptor.is_null() || dacl.is_null() {
            return Err(redacted_error());
        }
        let descriptor = OwnedSecurityDescriptor(descriptor);
        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: descriptor is live and the control/revision outputs are writable.
        if unsafe { GetSecurityDescriptorControl(descriptor.0.cast(), &mut control, &mut revision) }
            == 0
        {
            return Err(redacted_error());
        }
        let mut acl_size = ACL_SIZE_INFORMATION::default();
        // SAFETY: dacl points into the live descriptor and acl_size is correctly sized.
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut acl_size as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(redacted_error());
        }
        if control & SE_DACL_PROTECTED == 0 || acl_size.AceCount != 2 {
            return Ok(false);
        }

        let mut system_allowed = false;
        let mut owner_rights_allowed = false;
        for index in 0..acl_size.AceCount {
            let mut ace = ptr::null_mut();
            // SAFETY: `dacl` is live for this scope and `ace` is a writable output slot.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err(redacted_error());
            }
            let ace_bytes = ace.cast::<u8>();
            // SAFETY: a valid ACE begins with ACE_HEADER: type, flags, and size.
            let (ace_type, ace_flags, ace_size) = unsafe {
                (
                    *ace_bytes,
                    *ace_bytes.add(1),
                    u16::from_le_bytes([*ace_bytes.add(2), *ace_bytes.add(3)]) as usize,
                )
            };
            if ace_type != 0 || ace_flags != expected_ace_flags || ace_size < 16 {
                return Ok(false);
            }
            // ACCESS_ALLOWED_ACE stores its mask after the four-byte ACE_HEADER and its SID
            // immediately after the four-byte access mask.
            // SAFETY: the ACL reported this ACE size and the minimum length above covers both.
            let (access_mask, sid) = unsafe {
                (
                    u32::from_le_bytes([
                        *ace_bytes.add(4),
                        *ace_bytes.add(5),
                        *ace_bytes.add(6),
                        *ace_bytes.add(7),
                    ]),
                    ace_bytes.add(8).cast::<std::ffi::c_void>(),
                )
            };
            if access_mask == 0 {
                return Ok(false);
            }
            // SAFETY: SID begins inside this live allowed ACE; IsValidSid validates its layout
            // before GetLengthSid reads the sub-authority count.
            if unsafe { IsValidSid(sid) } == 0 {
                return Ok(false);
            }
            // SAFETY: IsValidSid succeeded for the SID pointer inside the live ACE.
            let sid_length = unsafe { GetLengthSid(sid) } as usize;
            if sid_length == 0 || ace_size != 8 + sid_length {
                return Ok(false);
            }
            // SAFETY: GetLengthSid bounded this slice to the SID embedded in the live ACE.
            let sid_bytes = unsafe { slice::from_raw_parts(sid.cast::<u8>(), sid_length) };
            if sid_bytes.len() < SID_HEADER_BYTES || sid_bytes[0] != 1 {
                return Ok(false);
            }
            let subauthority_count = sid_bytes[1] as usize;
            if SID_HEADER_BYTES + subauthority_count * 4 != sid_length {
                return Ok(false);
            }
            let identifier_authority = sid_bytes[2..SID_HEADER_BYTES]
                .iter()
                .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte));
            let subauthorities = sid_bytes[SID_HEADER_BYTES..]
                .chunks_exact(4)
                .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .collect::<Vec<_>>();
            match format_sid(identifier_authority, &subauthorities).as_str() {
                "S-1-5-18" if !system_allowed => system_allowed = true,
                "S-1-3-4" if !owner_rights_allowed => owner_rights_allowed = true,
                _ => return Ok(false),
            }
        }
        Ok(system_allowed && owner_rights_allowed)
    }
    #[cfg(test)]
    pub(super) fn test_security_summary(
        handle: HANDLE,
    ) -> io::Result<(Vec<u8>, Vec<u8>, Vec<u8>, bool)> {
        use windows_sys::Win32::Security::{
            ACL_SIZE_INFORMATION, AclSizeInformation, GetAclInformation, GetLengthSid,
        };

        let mut owner = ptr::null_mut();
        let mut group = ptr::null_mut();
        let mut dacl = ptr::null_mut();
        let mut descriptor = ptr::null_mut();
        // SAFETY: handle is live and each output pointer is writable; LocalFree releases the
        // returned descriptor after the SID and ACL contents have been copied.
        let status = unsafe {
            GetSecurityInfo(
                handle,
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
            || owner.is_null()
            || group.is_null()
            || dacl.is_null()
            || descriptor.is_null()
        {
            return Err(redacted_error());
        }
        let descriptor = OwnedSecurityDescriptor(descriptor);
        // SAFETY: owner/group point to valid SIDs within the live returned descriptor.
        let owner_len = unsafe { GetLengthSid(owner) } as usize;
        // SAFETY: owner/group point to valid SIDs within the live returned descriptor.
        let group_len = unsafe { GetLengthSid(group) } as usize;
        if owner_len == 0 || group_len == 0 {
            return Err(redacted_error());
        }
        // SAFETY: valid SID lengths were returned by GetLengthSid and both pointers remain
        // inside the live security descriptor until copied here.
        let owner = unsafe { slice::from_raw_parts(owner.cast::<u8>(), owner_len) }.to_vec();
        // SAFETY: valid SID lengths were returned by GetLengthSid and both pointers remain
        // inside the live security descriptor until copied here.
        let group = unsafe { slice::from_raw_parts(group.cast::<u8>(), group_len) }.to_vec();
        let mut acl_size = ACL_SIZE_INFORMATION::default();
        // SAFETY: dacl points inside the live descriptor and acl_size is a writable output.
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut acl_size as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(redacted_error());
        }
        let acl_len = acl_size.AclBytesInUse as usize;
        if acl_len == 0 {
            return Err(redacted_error());
        }
        // SAFETY: the ACL byte count is bounded by the ACL inside the live descriptor.
        let dacl = unsafe { slice::from_raw_parts(dacl.cast::<u8>(), acl_len) }.to_vec();
        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: descriptor remains live and both control outputs are writable.
        if unsafe { GetSecurityDescriptorControl(descriptor.0.cast(), &mut control, &mut revision) }
            == 0
        {
            return Err(redacted_error());
        }
        Ok((owner, group, dacl, control & SE_DACL_PROTECTED != 0))
    }
    pub(super) fn create_new_file_beneath(
        root: &OwnedHandle,
        path: &Path,
        bytes: &[u8],
    ) -> io::Result<()> {
        let components = validate_relative_file_path(path)?;
        let mut current = root;
        let mut opened_directories = Vec::with_capacity(components.len().saturating_sub(1));
        for component in &components[..components.len() - 1] {
            let next = match open_child_directory(current, component, false) {
                Ok(directory) => directory,
                Err(_) => create_child_directory(current, component)?,
            };
            validate_directory_handle(&next)?;
            opened_directories.push(next);
            current = opened_directories.last().expect("just pushed directory");
        }
        let file = create_child_file(current, components.last().ok_or_else(redacted_error)?)?;
        let mut written_total = 0usize;
        while written_total < bytes.len() {
            let count = (bytes.len() - written_total).min(u32::MAX as usize);
            let mut written = 0u32;
            // SAFETY: file is a live synchronous handle with FILE_WRITE_DATA access and the
            // source slice covers `count` bytes for the duration of this call.
            let ok = unsafe {
                WriteFile(
                    file.0,
                    bytes[written_total..].as_ptr(),
                    count as u32,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 || written as usize > count {
                return Err(redacted_error());
            }
            written_total += written as usize;
        }
        // SAFETY: the owned file handle is live and writable.
        if unsafe { FlushFileBuffers(file.0) } == 0 {
            return Err(redacted_error());
        }
        mark_handle_read_only(&file)?;
        Ok(())
    }
    pub(super) fn create_new_directory_beneath(
        root: &OwnedHandle,
        path: &Path,
    ) -> io::Result<VerifiedDirectory> {
        let components = validate_relative_file_path(path)?;
        let mut current = root;
        let mut opened_directories = Vec::with_capacity(components.len());
        for component in &components {
            let next = create_child_directory(current, component)?;
            validate_directory_handle(&next)?;
            opened_directories.push(next);
            current = opened_directories.last().expect("just pushed directory");
        }
        let directory = opened_directories.pop().ok_or_else(redacted_error)?;
        let identity = directory_identity(&directory)?;
        Ok(VerifiedDirectory {
            _handle: directory,
            _replacement_handle: None,
            identity,
        })
    }
    fn validate_directory_handle(handle: &OwnedHandle) -> io::Result<()> {
        let mut attributes = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: `handle` owns a live filesystem handle and the correctly sized, aligned
        // output structure is writable for the duration of the call.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FileAttributeTagInfo,
                (&mut attributes as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0
            || attributes.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || attributes.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(redacted_error());
        }
        Ok(())
    }
    fn directory_identity(handle: &OwnedHandle) -> io::Result<DirectoryIdentity> {
        let mut information = FILE_ID_INFO::default();
        // SAFETY: `handle` owns a live filesystem handle and the correctly sized, aligned
        // output structure is writable for the duration of the call.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FileIdInfo,
                (&mut information as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if ok == 0
            || information.VolumeSerialNumber == 0
            || information.FileId.Identifier == [0; 16]
        {
            return Err(redacted_error());
        }
        Ok(DirectoryIdentity {
            volume_serial_number: information.VolumeSerialNumber,
            file_id: information.FileId.Identifier,
        })
    }
    pub(super) fn scan_regular_files_without_reparse(
        root: &OwnedHandle,
        root_identity: DirectoryIdentity,
        max_depth: usize,
        max_entries: usize,
    ) -> io::Result<Vec<ScannedRegularFile>> {
        if max_depth == 0 || max_entries == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory scan limits must be positive",
            ));
        }
        validate_directory_handle(root)?;
        if directory_identity(root)? != root_identity {
            return Err(redacted_error());
        }

        let mut results = Vec::new();
        let mut entries_seen = 0usize;
        scan_directory_handle_recursive(
            root,
            root_identity.volume_serial_number(),
            "",
            0,
            max_depth,
            max_entries,
            &mut entries_seen,
            &mut results,
        )?;
        Ok(results)
    }
    #[allow(clippy::too_many_arguments)]
    fn scan_directory_handle_recursive(
        dir_handle: &OwnedHandle,
        root_volume_serial: u64,
        prefix: &str,
        depth: usize,
        max_depth: usize,
        max_entries: usize,
        entries_seen: &mut usize,
        results: &mut Vec<ScannedRegularFile>,
    ) -> io::Result<()> {
        const BUFFER_BYTES: usize = 64 * 1024;
        let mut buffer = vec![0usize; BUFFER_BYTES.div_ceil(size_of::<usize>())];
        let buffer_len = u32::try_from(buffer.len() * size_of::<usize>())
            .map_err(|_| redacted_error())?;
        let mut first_call = true;

        loop {
            let info_class = if first_call {
                first_call = false;
                FileFullDirectoryRestartInfo
            } else {
                FileFullDirectoryInfo
            };

            // SAFETY: `dir_handle` is a verified live directory handle opened with
            // FILE_LIST_DIRECTORY; `buffer` is pointer-aligned and writable for `buffer_len` bytes.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    dir_handle.0,
                    info_class,
                    buffer.as_mut_ptr().cast(),
                    buffer_len,
                )
            };
            if ok == 0 {
                // SAFETY: GetLastError reads the immediately preceding Win32 failure on this thread.
                let err = unsafe { GetLastError() };
                if err == ERROR_NO_MORE_FILES {
                    break;
                }
                return Err(redacted_error());
            }

            let raw = buffer.as_ptr().cast::<u8>();
            let header_len = offset_of!(FILE_FULL_DIR_INFO, FileName);
            let mut offset = 0usize;

            loop {
                if offset
                    .checked_add(header_len)
                    .is_none_or(|end| end > buffer_len as usize)
                {
                    return Err(redacted_error());
                }

                // SAFETY: Bounds check above proves the fixed header of FILE_FULL_DIR_INFO
                // fits within the initialized query buffer.
                let (next_offset, last_write_time, end_of_file, file_attributes, name_bytes) = unsafe {
                    let info = raw.add(offset).cast::<FILE_FULL_DIR_INFO>();
                    (
                        ptr::addr_of!((*info).NextEntryOffset).read_unaligned(),
                        ptr::addr_of!((*info).LastWriteTime).read_unaligned(),
                        ptr::addr_of!((*info).EndOfFile).read_unaligned(),
                        ptr::addr_of!((*info).FileAttributes).read_unaligned(),
                        ptr::addr_of!((*info).FileNameLength).read_unaligned() as usize,
                    )
                };

                if name_bytes == 0
                    || name_bytes % size_of::<u16>() != 0
                    || offset
                        .checked_add(header_len)
                        .and_then(|start| start.checked_add(name_bytes))
                        .is_none_or(|end| end > buffer_len as usize)
                {
                    return Err(redacted_error());
                }

                // SAFETY: Validated `name_bytes` slice lies strictly inside `buffer`.
                let name_utf16: Vec<u16> = unsafe {
                    let info = raw.add(offset).cast::<FILE_FULL_DIR_INFO>();
                    let name_ptr = ptr::addr_of!((*info).FileName).cast::<u16>();
                    let count = name_bytes / size_of::<u16>();
                    let mut units = Vec::with_capacity(count);
                    for idx in 0..count {
                        units.push(ptr::read_unaligned(name_ptr.add(idx)));
                    }
                    units
                };

                let is_dot = name_utf16 == [b'.' as u16]
                    || name_utf16 == [b'.' as u16, b'.' as u16];
                let is_reparse = file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                let has_invalid_unit = name_utf16
                    .iter()
                    .any(|unit| *unit == 0 || *unit == b'/' as u16 || *unit == b'\\' as u16);

                if !is_dot && !is_reparse && !has_invalid_unit {
                    *entries_seen = entries_seen
                        .checked_add(1)
                        .filter(|count| *count <= max_entries)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::Other,
                                "directory scan budget exceeded",
                            )
                        })?;

                    let file_name =
                        String::from_utf16(&name_utf16).map_err(|_| redacted_error())?;
                    let relative_path = if prefix.is_empty() {
                        file_name.clone()
                    } else {
                        format!("{prefix}/{file_name}")
                    };

                    if file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        let next_depth = depth
                            .checked_add(1)
                            .filter(|d| *d <= max_depth)
                            .ok_or_else(|| {
                                io::Error::new(
                                    io::ErrorKind::Other,
                                    "directory scan budget exceeded",
                                )
                            })?;
                        // Open subdirectory strictly relative to `dir_handle` with OBJ_DONT_REPARSE.
                        if let Ok(child_dir) = open_child_directory(dir_handle, &name_utf16, false)
                            && validate_directory_handle(&child_dir).is_ok()
                            && let Ok(child_id) = directory_identity(&child_dir)
                            && child_id.volume_serial_number() == root_volume_serial
                        {
                            scan_directory_handle_recursive(
                                &child_dir,
                                root_volume_serial,
                                &relative_path,
                                next_depth,
                                max_depth,
                                max_entries,
                                entries_seen,
                                results,
                            )?;
                        }
                    } else if let Some((volume_serial, file_id, size_bytes, modified_filetime)) =
                        observe_child_regular_file_metadata(
                            dir_handle,
                            &name_utf16,
                            root_volume_serial,
                            end_of_file,
                            last_write_time,
                        )?
                    {
                        results.push(ScannedRegularFile {
                            relative_path,
                            file_name,
                            volume_serial_number: volume_serial,
                            file_id,
                            size_bytes,
                            modified_filetime,
                        });
                    }
                }

                if next_offset == 0 {
                    break;
                }
                if (next_offset as usize) < header_len + name_bytes {
                    return Err(redacted_error());
                }
                offset = offset
                    .checked_add(next_offset as usize)
                    .filter(|next| *next < buffer_len as usize)
                    .ok_or_else(redacted_error)?;
            }
        }

        Ok(())
    }
    fn observe_child_regular_file_metadata(
        parent: &OwnedHandle,
        component: &[u16],
        expected_volume_serial: u64,
        fallback_end_of_file: i64,
        fallback_last_write_time: i64,
    ) -> io::Result<Option<(u64, [u8; 16], u64, i64)>> {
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
            SecurityDescriptor: ptr::null_mut(),
            SecurityQualityOfService: ptr::null_mut(),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let mut handle: HANDLE = ptr::null_mut();

        // SAFETY: `parent` is a verified live directory handle, `component` is a single
        // UTF-16 entry name, and OBJ_DONT_REPARSE + FILE_OPEN_REPARSE_POINT prevent any
        // symlink/reparse traversal while requesting metadata-only attributes access.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                &attributes,
                &mut io_status,
                ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_OPEN,
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                ptr::null(),
                0,
            )
        };
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            // Entry may have been replaced by a reparse point or removed concurrently; skip it.
            return Ok(None);
        }
        let opened = OwnedHandle(handle);

        let mut tag_info = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: `opened` is a live handle and `tag_info` is a writable output buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                opened.0,
                FileAttributeTagInfo,
                (&mut tag_info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        } == 0
        {
            return Ok(None);
        }
        if tag_info.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return Ok(None);
        }

        let mut id_info = FILE_ID_INFO::default();
        // SAFETY: `opened` is a live handle and `id_info` is a writable output buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                opened.0,
                FileIdInfo,
                (&mut id_info as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
        {
            return Err(redacted_error());
        }
        if id_info.VolumeSerialNumber != expected_volume_serial {
            return Ok(None);
        }

        let mut std_info = FILE_STANDARD_INFO::default();
        // SAFETY: `opened` is a live handle and `std_info` is a writable output buffer.
        let size_bytes = if unsafe {
            GetFileInformationByHandleEx(
                opened.0,
                FileStandardInfo,
                (&mut std_info as *mut FILE_STANDARD_INFO).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        } != 0
        {
            u64::try_from(std_info.EndOfFile).unwrap_or(0)
        } else {
            u64::try_from(fallback_end_of_file).unwrap_or(0)
        };

        let mut basic_info = FILE_BASIC_INFO::default();
        // SAFETY: `opened` is a live handle and `basic_info` is a writable output buffer.
        let modified_filetime = if unsafe {
            GetFileInformationByHandleEx(
                opened.0,
                FileBasicInfo,
                (&mut basic_info as *mut FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } != 0
        {
            basic_info.LastWriteTime
        } else {
            fallback_last_write_time
        };

        Ok(Some((
            id_info.VolumeSerialNumber,
            id_info.FileId.Identifier,
            size_bytes,
            modified_filetime,
        )))
    }
    pub struct ContainedChild {
        child: Child,
        job: OwnedHandle,
        primary_thread: OwnedHandle,
        exit_status: Option<ExitStatus>,
        resumed: bool,
        finished: bool,
    }
    impl ContainedChild {
        pub fn id(&self) -> u32 {
            self.child.id()
        }

        pub fn resume(&mut self) -> io::Result<()> {
            if self.resumed || self.finished {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "contained process cannot be resumed in its current state",
                ));
            }

            // SAFETY: `primary_thread` is an owned thread handle opened while
            // the process was suspended and retained for this transition.
            let previous_suspend_count = unsafe { ResumeThread(self.primary_thread.0) };
            if previous_suspend_count != 1 {
                self.terminate_and_reap();
                return Err(containment_error());
            }
            self.resumed = true;
            Ok(())
        }

        pub fn take_stdout(&mut self) -> io::Result<Option<ChildStdout>> {
            if !self.resumed || self.finished {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "contained process output is unavailable before resume",
                ));
            }
            Ok(self.child.stdout.take())
        }

        pub fn take_stdin(&mut self) -> io::Result<Option<ChildStdin>> {
            if !self.resumed || self.finished {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "contained process input is unavailable before resume",
                ));
            }
            Ok(self.child.stdin.take())
        }

        pub fn take_stderr(&mut self) -> io::Result<Option<ChildStderr>> {
            if !self.resumed || self.finished {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "contained process error output is unavailable before resume",
                ));
            }
            Ok(self.child.stderr.take())
        }

        pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            if !self.resumed || self.finished {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "contained process cannot be waited in its current state",
                ));
            }
            let status = match &self.exit_status {
                Some(status) => Some(status.clone()),
                None => self.child.try_wait()?,
            };
            if let Some(status) = status {
                self.exit_status = Some(status.clone());
                let settled = report_exit_only_after_job_empty(Some(status), || {
                    active_job_process_count(&self.job)
                })?;
                if settled.is_none() {
                    return Ok(None);
                }
                self.finished = true;
                return Ok(settled);
            }
            Ok(None)
        }

        pub fn wait(&mut self) -> io::Result<ExitStatus> {
            if !self.resumed || self.finished {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "contained process cannot be waited in its current state",
                ));
            }
            let deadline = Instant::now()
                .checked_add(CHILD_WAIT_QUIESCENCE_TIMEOUT)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "process wait timeout out of range",
                    )
                })?;
            loop {
                match self.try_wait() {
                    Ok(Some(status)) => return Ok(status),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(None) => {
                        let timeout_error = io::Error::new(
                            io::ErrorKind::TimedOut,
                            "contained process tree did not settle before its deadline",
                        );
                        return self.terminate_reap_and_confirm(timeout_error);
                    }
                    Err(error) => return self.terminate_reap_and_confirm(error),
                }
            }
        }

        fn terminate_reap_and_confirm(&mut self, error: io::Error) -> io::Result<ExitStatus> {
            if self.kill_tree().is_err() {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return Err(error);
            }
            let status = self.child.wait()?;
            self.exit_status = Some(status.clone());
            // Killing the tree after a wait failure is cleanup, not success.
            // Always surface the original error (including TimedOut) once the
            // Job Object has been asked to terminate.
            let _ = status;
            match self.wait_for_job_quiescence(CHILD_WAIT_CLEANUP_TIMEOUT) {
                Ok(()) => {
                    self.finished = true;
                    Err(error)
                }
                Err(_) => Err(error),
            }
        }

        pub fn kill_tree(&mut self) -> io::Result<()> {
            // SAFETY: `job` is a private Job Object created by this crate and
            // configured with KILL_ON_JOB_CLOSE before any child was assigned.
            let terminated = unsafe { TerminateJobObject(self.job.0, 1) };
            if terminated == 0 {
                return Err(containment_error());
            }
            Ok(())
        }

        /// Waits until the Job Object reports no active processes. Direct-child exit
        /// alone is not evidence that descendants have stopped. Query failures and
        /// deadline expiry both return errors, so callers must keep writer authority
        /// fenced unless this exact process tree reaches zero.
        pub fn wait_for_job_quiescence(&self, timeout: Duration) -> io::Result<()> {
            wait_until_job_empty(timeout, Duration::from_millis(10), || {
                active_job_process_count(&self.job)
            })
        }

        fn terminate_and_reap(&mut self) {
            // The process is still suspended until `resume` succeeds. Closing
            // the Job Object terminates any assigned process even if the API
            // call itself fails; Child::kill is the direct-child fallback.
            // SAFETY: `job` is the private Job Object owned by this value.
            unsafe { TerminateJobObject(self.job.0, 1) };
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
        }
    }
    fn active_job_process_count_raw(job: HANDLE) -> io::Result<u32> {
        let mut information = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let mut returned_length = 0_u32;
        // SAFETY: `job` is a live Job Object handle. The output structure and
        // returned-length slot are writable and sized for this information class.
        let queried = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicAccountingInformation,
                (&mut information as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                &mut returned_length,
            )
        };
        if queried == 0
            || returned_length < size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32
        {
            return Err(containment_error());
        }
        Ok(information.ActiveProcesses)
    }
    fn active_job_process_count(job: &OwnedHandle) -> io::Result<u32> {
        active_job_process_count_raw(job.0)
    }
    pub(crate) fn wait_for_raw_job_quiescence(job: HANDLE, timeout: Duration) -> io::Result<()> {
        wait_until_job_empty(timeout, Duration::from_millis(10), || {
            active_job_process_count_raw(job)
        })
    }
