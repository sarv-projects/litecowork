/// Streaming variant that exposes only monotonic counters so callers can report a
/// truthful PARTIAL summary if bounded traversal stops after observing entries.
#[cfg(target_os = "linux")]
pub(crate) fn visit_regular_files_with_progress<F, C, P>(
    selection: &OpenedDirectorySelection,
    limits: LocalFileScanLimits,
    mut is_cancelled: C,
    mut visitor: F,
    mut progress: P,
) -> Result<LocalFileScanSummary, LocalFileScanError>
where
    F: FnMut(&LocalFileScanEntry) -> Result<(), LocalFileScanError>,
    C: FnMut() -> bool,
    P: FnMut(LocalFileScanSummary),
{
    let summary = scan_regular_files_inner(
        selection,
        limits,
        &mut is_cancelled,
        &mut progress,
        &mut || {},
        &mut |entry| visitor(&entry),
    )?;
    Ok(LocalFileScanSummary {
        entries_visited: summary.entries_visited,
        files_visited: summary.files_visited,
    })
}

#[cfg(target_os = "macos")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "streaming scanner remains fail-closed until a qualified macOS file-handle path exists"
    )
)]
pub(crate) fn visit_regular_files<F, C>(
    _selection: &OpenedDirectorySelection,
    _limits: LocalFileScanLimits,
    _is_cancelled: C,
    _visitor: F,
) -> Result<LocalFileScanSummary, LocalFileScanError>
where
    F: FnMut(&LocalFileScanEntry) -> Result<(), LocalFileScanError>,
    C: FnMut() -> bool,
{
    Err(LocalFileScanError::UnsupportedPlatform)
}

#[cfg(target_os = "linux")]
fn scan_regular_files_inner<F, C>(
    selection: &OpenedDirectorySelection,
    limits: LocalFileScanLimits,
    is_cancelled: &mut C,
    progress: &mut impl FnMut(LocalFileScanSummary),
    before_entry_open: &mut impl FnMut(),
    visitor: &mut F,
) -> Result<LocalFileScanSummary, LocalFileScanError>
where
    F: FnMut(LocalFileScanEntry) -> Result<(), LocalFileScanError>,
    C: FnMut() -> bool,
{
    use rustix::fs::{AtFlags, Mode, OFlags, fstat, openat};

    if limits.max_depth == 0
        || limits.max_depth > MAX_SCAN_DEPTH
        || limits.max_entries == 0
        || limits.max_entries > MAX_SCAN_ENTRIES
        || limits.max_locator_bytes == 0
        || limits.max_locator_bytes > MAX_SCAN_LOCATOR_BYTES
    {
        return Err(LocalFileScanError::InvalidLimits);
    }
    if is_cancelled() {
        return Err(LocalFileScanError::Cancelled);
    }
    selection
        .revalidate_with_cancel(&mut *is_cancelled)
        .map_err(|error| match error {
            LocalDirectoryError::ScanDeadlineExceeded => LocalFileScanError::Cancelled,
            _ => LocalFileScanError::RootChanged,
        })?;

    let root_handle = openat(
        &selection.handle,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| LocalFileScanError::OpenFailed)?;
    let root_stat = fstat(&root_handle).map_err(|_| LocalFileScanError::OpenFailed)?;
    let (root_filesystem_instance_id, root_file_id) = selection.identity.unix_ids();
    if root_stat.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
        || root_stat.st_dev as u64 != root_filesystem_instance_id
        || root_stat.st_ino as u64 != root_file_id
    {
        return Err(LocalFileScanError::RootChanged);
    }
    let root_mount_id = mount_id_at(&root_handle, "", AtFlags::EMPTY_PATH)?;

    let mut summary = LocalFileScanSummary {
        entries_visited: 0,
        files_visited: 0,
    };
    let mut visited_path_bytes = 0usize;
    let mut entries_considered = 0usize;
    visit_directory_recursively(
        selection,
        &root_handle,
        &[],
        0,
        root_filesystem_instance_id,
        root_mount_id,
        &limits,
        is_cancelled,
        progress,
        before_entry_open,
        visitor,
        &mut summary,
        &mut visited_path_bytes,
        &mut entries_considered,
    )?;
    if is_cancelled() {
        return Err(LocalFileScanError::Cancelled);
    }

    // Detect replacement or disappearance of the selected path during traversal. A
    // successful metadata pass is still not a tree snapshot: callers must fence the
    // root version at commit and must not infer absence from one pass alone.
    selection
        .revalidate_with_cancel(&mut *is_cancelled)
        .map_err(|error| match error {
            LocalDirectoryError::ScanDeadlineExceeded => LocalFileScanError::Cancelled,
            _ => LocalFileScanError::RootChanged,
        })?;
    if is_cancelled() {
        return Err(LocalFileScanError::Cancelled);
    }
    Ok(summary)
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn visit_directory_recursively<F, C>(
    selection: &OpenedDirectorySelection,
    directory_handle: &rustix::fd::OwnedFd,
    directory_locator: &[u8],
    directory_depth: usize,
    root_device_id: u64,
    root_mount_id: u64,
    limits: &LocalFileScanLimits,
    is_cancelled: &mut C,
    progress: &mut impl FnMut(LocalFileScanSummary),
    before_entry_open: &mut impl FnMut(),
    visitor: &mut F,
    summary: &mut LocalFileScanSummary,
    visited_path_bytes: &mut usize,
    entries_considered: &mut usize,
) -> Result<(), LocalFileScanError>
where
    F: FnMut(LocalFileScanEntry) -> Result<(), LocalFileScanError>,
    C: FnMut() -> bool,
{
    use rustix::fs::{AtFlags, Dir, Mode, OFlags, ResolveFlags, fstat, openat2};
    use std::os::unix::ffi::OsStrExt;

    verify_directory_remains_beneath_root(
        selection,
        directory_locator,
        directory_handle,
        root_mount_id,
    )?;
    let mut listing =
        Dir::read_from(directory_handle).map_err(|_| LocalFileScanError::ReadFailed)?;
    while let Some(entry) = listing.read() {
        if is_cancelled() {
            return Err(LocalFileScanError::Cancelled);
        }
        verify_directory_remains_beneath_root(
            selection,
            directory_locator,
            directory_handle,
            root_mount_id,
        )?;
        let entry = entry.map_err(|_| LocalFileScanError::ReadFailed)?;
        let name = entry.file_name();
        let name_bytes = name.to_bytes();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }

        *entries_considered = entries_considered
            .checked_add(1)
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        if *entries_considered > limits.max_entries {
            return Err(LocalFileScanError::BudgetExceeded);
        }

        let depth = directory_depth
            .checked_add(1)
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        if depth > limits.max_depth || depth > MAX_SCAN_DEPTH {
            return Err(LocalFileScanError::BudgetExceeded);
        }
        let mut relative_locator = directory_locator.to_vec();
        if !relative_locator.is_empty() {
            relative_locator.push(b'/');
        }
        relative_locator.extend_from_slice(name_bytes);
        let next_path_bytes = visited_path_bytes
            .checked_add(relative_locator.len())
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        if next_path_bytes > limits.max_locator_bytes {
            return Err(LocalFileScanError::BudgetExceeded);
        }
        *visited_path_bytes = next_path_bytes;
        // Prune known private/generated paths before resolving or opening them. They
        // never contribute metadata observations or visible progress counts.
        if excluded_root_entry(name_bytes) {
            continue;
        }

        // Resolve the complete candidate path from the selected root. The retained
        // directory stream may have been detached after the point-in-time check above;
        // never use it as authority to stat or open an entry.
        before_entry_open();
        let inspected = openat2(
            &selection.handle,
            std::ffi::OsStr::from_bytes(&relative_locator),
            file_metadata_open_flags(),
            Mode::empty(),
            ResolveFlags::BENEATH
                | ResolveFlags::NO_SYMLINKS
                | ResolveFlags::NO_MAGICLINKS
                | ResolveFlags::NO_XDEV,
        )
        .map_err(|error| {
            if error == rustix::io::Errno::XDEV {
                LocalFileScanError::MountBoundary
            } else {
                LocalFileScanError::EntryChanged
            }
        })?;
        let metadata = fstat(&inspected).map_err(|_| LocalFileScanError::EntryChanged)?;
        let entry_mount_id = mount_id_at(&inspected, "", AtFlags::EMPTY_PATH)?;
        if entry_mount_id != root_mount_id {
            return Err(LocalFileScanError::MountBoundary);
        }

        summary.entries_visited = summary
            .entries_visited
            .checked_add(1)
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        progress(*summary);

        let file_type = metadata.st_mode & DIRECTORY_TYPE_MASK;
        if file_type == 0o120000 {
            // Directory entries are untrusted and may be symlinks to arbitrary
            // locations. They are never opened or followed.
            continue;
        }
        if file_type == DIRECTORY_TYPE {
            if metadata.st_dev as u64 != root_device_id {
                return Err(LocalFileScanError::MountBoundary);
            }
            let child = openat2(
                &selection.handle,
                std::ffi::OsStr::from_bytes(&relative_locator),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
                ResolveFlags::BENEATH
                    | ResolveFlags::NO_SYMLINKS
                    | ResolveFlags::NO_MAGICLINKS
                    | ResolveFlags::NO_XDEV,
            )
            .map_err(|error| {
                if error == rustix::io::Errno::XDEV {
                    LocalFileScanError::MountBoundary
                } else {
                    LocalFileScanError::EntryChanged
                }
            })?;
            let after_open = fstat(&child).map_err(|_| LocalFileScanError::EntryChanged)?;
            let opened_mount_id = mount_id_at(&child, "", AtFlags::EMPTY_PATH)?;
            if after_open.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
                || after_open.st_dev != metadata.st_dev
                || after_open.st_ino != metadata.st_ino
            {
                return Err(LocalFileScanError::EntryChanged);
            }
            if after_open.st_dev as u64 != root_device_id {
                return Err(LocalFileScanError::MountBoundary);
            }
            if opened_mount_id != root_mount_id {
                return Err(LocalFileScanError::MountBoundary);
            }
            visit_directory_recursively(
                selection,
                &child,
                &relative_locator,
                depth,
                root_device_id,
                root_mount_id,
                limits,
                is_cancelled,
                progress,
                before_entry_open,
                visitor,
                summary,
                visited_path_bytes,
                entries_considered,
            )?;
            continue;
        }
        if file_type != 0o100000 {
            // Sockets, FIFOs, devices, and other special entries are not files
            // the local indexer may observe.
            continue;
        }
        if metadata.st_dev as u64 != root_device_id {
            return Err(LocalFileScanError::MountBoundary);
        }

        if metadata.st_size < 0 {
            return Err(LocalFileScanError::EntryChanged);
        }

        summary.files_visited = summary
            .files_visited
            .checked_add(1)
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        progress(*summary);
        visitor(LocalFileScanEntry {
            relative_locator,
            display_basename: display_basename(name_bytes),
            identity: RawLocalFileIdentity {
                device_id: metadata.st_dev as u64,
                file_id: metadata.st_ino as u64,
            },
            mount_id: entry_mount_id,
            size_bytes: metadata.st_size as u64,
            modified_at: file_modified_at(metadata.st_mtime, metadata.st_mtime_nsec),
            file_handle: inspected,
        })?;
    }
    verify_directory_remains_beneath_root(
        selection,
        directory_locator,
        directory_handle,
        root_mount_id,
    )?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn file_modified_at(seconds: i64, nanoseconds: u64) -> Option<String> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    if nanoseconds >= 1_000_000_000 {
        return None;
    }
    let timestamp = i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds);
    OffsetDateTime::from_unix_timestamp_nanos(timestamp)
        .ok()?
        .format(&Rfc3339)
        .ok()
}

/// Re-resolves each directory from the selected root with Linux `openat2` resolution
/// constraints. A retained child descriptor is not sufficient authority after its name
/// has been moved outside the selected tree. This is a point-in-time check; a later move
/// can still race the next filesystem operation, so visitors must stage results until the
/// whole traversal returns successfully.
#[cfg(target_os = "linux")]
fn verify_directory_remains_beneath_root(
    selection: &OpenedDirectorySelection,
    relative_locator: &[u8],
    directory_handle: &rustix::fd::OwnedFd,
    root_mount_id: u64,
) -> Result<(), LocalFileScanError> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, fstat, openat2};
    use std::os::unix::ffi::OsStrExt;

    if relative_locator.contains(&0) {
        return Err(LocalFileScanError::EntryChanged);
    }
    let relative_path = if relative_locator.is_empty() {
        std::ffi::OsStr::new(".")
    } else {
        std::ffi::OsStr::from_bytes(relative_locator)
    };
    let reopened = openat2(
        &selection.handle,
        relative_path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map_err(|_| LocalFileScanError::EntryChanged)?;
    let reopened_stat = fstat(&reopened).map_err(|_| LocalFileScanError::EntryChanged)?;
    let retained_stat = fstat(directory_handle).map_err(|_| LocalFileScanError::EntryChanged)?;
    if reopened_stat.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
        || retained_stat.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
        || reopened_stat.st_dev != retained_stat.st_dev
        || reopened_stat.st_ino != retained_stat.st_ino
        || mount_id_at(&reopened, "", rustix::fs::AtFlags::EMPTY_PATH)? != root_mount_id
    {
        return Err(LocalFileScanError::EntryChanged);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn mount_id_at<Fd, Path>(
    directory: Fd,
    path: Path,
    flags: rustix::fs::AtFlags,
) -> Result<u64, LocalFileScanError>
where
    Fd: rustix::fd::AsFd,
    Path: rustix::path::Arg,
{
    use rustix::fs::{StatxFlags, statx};

    let observation = statx(directory, path, flags, StatxFlags::MNT_ID)
        .map_err(|_| LocalFileScanError::MountIdentityUnavailable)?;
    if observation.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(LocalFileScanError::MountIdentityUnavailable);
    }
    Ok(observation.stx_mnt_id)
}

/// Reads bytes from the exact regular file handle retained by the Linux metadata scan.
/// Candidate names are opened only with O_PATH during scanning; readable access is
/// obtained by reopening the held descriptor through a verified procfs fd directory.
/// On success, the returned bytes are the exact observation to hash; callers must not
/// substitute a later path read. The pre/post size and timestamp comparison is only a
/// best-effort mutation detector, not an atomic filesystem snapshot and not a guarantee
/// that every in-place write will be detected. `EntryChanged` requires a fresh scan before
/// retrying so the current name and identity are pinned again.
#[cfg(target_os = "linux")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "bounded reader awaits the durable WorldIndexer integration"
    )
)]
pub(crate) fn read_bounded_file(
    selection: &OpenedDirectorySelection,
    entry: &LocalFileScanEntry,
    max_bytes: usize,
) -> Result<Vec<u8>, LocalFileScanError> {
    read_bounded_file_inner(selection, entry, max_bytes, || {}, || {}, || false)
}

/// Reads one pinned file while checking cancellation between bounded 8 KiB reads.
/// Cancellation cannot interrupt an individual kernel read already in progress, but it
/// prevents continuing the remainder of an oversized/slow file after that read returns.
#[cfg(target_os = "linux")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "cancellation-aware reader awaits durable WorldIndexer integration"
    )
)]
pub(crate) fn read_bounded_file_with_cancel<C>(
    selection: &OpenedDirectorySelection,
    entry: &LocalFileScanEntry,
    max_bytes: usize,
    is_cancelled: C,
) -> Result<Vec<u8>, LocalFileScanError>
where
    C: FnMut() -> bool,
{
    read_bounded_file_inner(selection, entry, max_bytes, || {}, || {}, is_cancelled)
}

#[cfg(all(target_os = "linux", test))]
fn read_bounded_file_with_hooks(
    selection: &OpenedDirectorySelection,
    entry: &LocalFileScanEntry,
    max_bytes: usize,
    before_reopen: impl FnOnce(),
    after_read: impl FnOnce(),
) -> Result<Vec<u8>, LocalFileScanError> {
    read_bounded_file_inner(
        selection,
        entry,
        max_bytes,
        before_reopen,
        after_read,
        || false,
    )
}

#[cfg(target_os = "linux")]
fn read_bounded_file_inner(
    selection: &OpenedDirectorySelection,
    entry: &LocalFileScanEntry,
    max_bytes: usize,
    before_reopen: impl FnOnce(),
    after_read: impl FnOnce(),
    mut is_cancelled: impl FnMut() -> bool,
) -> Result<Vec<u8>, LocalFileScanError> {
    use rustix::fs::{AtFlags, Mode, OFlags, fstat, open, openat};
    use std::io::Read;
    use std::os::fd::AsRawFd;

    let max_read = max_bytes
        .checked_add(1)
        .ok_or(LocalFileScanError::BudgetExceeded)?;
    if is_cancelled() {
        return Err(LocalFileScanError::Cancelled);
    }
    selection
        .revalidate()
        .map_err(|_| LocalFileScanError::RootChanged)?;
    let pinned_stat = fstat(&entry.file_handle).map_err(|_| LocalFileScanError::EntryChanged)?;
    if !matches_entry_identity(&pinned_stat, entry)
        || pinned_stat.st_mode & DIRECTORY_TYPE_MASK != 0o100000
    {
        return Err(LocalFileScanError::EntryChanged);
    }
    if mount_id_at(&entry.file_handle, "", AtFlags::EMPTY_PATH)? != entry.mount_id {
        return Err(LocalFileScanError::MountBoundary);
    }

    // Tests use this seam to place a replacement precisely between metadata pinning
    // and the procfs reopen. Production always supplies a no-op.
    before_reopen();
    let (parent, leaf) = open_entry_parent(selection, entry)?;
    ensure_entry_name_matches(&parent, &leaf, entry)?;

    // /proc/self is a procfs magic link, so open it relative to a verified procfs root.
    // Retain and verify the final fd directory before using the numeric held-fd name.
    const PROC_SUPER_MAGIC: i64 = 0x9fa0;
    let proc_root = open(
        "/proc",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| LocalFileScanError::ReadFailed)?;
    verify_procfs_directory(&proc_root, PROC_SUPER_MAGIC)?;
    let proc_self = openat(
        &proc_root,
        "self",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| LocalFileScanError::ReadFailed)?;
    verify_procfs_directory(&proc_self, PROC_SUPER_MAGIC)?;
    let proc_fds = openat(
        &proc_self,
        "fd",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| LocalFileScanError::ReadFailed)?;
    verify_procfs_directory(&proc_fds, PROC_SUPER_MAGIC)?;

    // This is the sole O_RDONLY open of the content. The path is the decimal descriptor
    // opened with O_PATH|O_NOFOLLOW during enumeration, never a WorkspaceRoot name.
    let readable = openat(
        &proc_fds,
        entry.file_handle.as_raw_fd().to_string(),
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| LocalFileScanError::ReadFailed)?;
    let before_read = fstat(&readable).map_err(|_| LocalFileScanError::EntryChanged)?;
    if !matches_entry_identity(&before_read, entry)
        || before_read.st_mode & DIRECTORY_TYPE_MASK != 0o100000
    {
        return Err(LocalFileScanError::EntryChanged);
    }
    if mount_id_at(&readable, "", AtFlags::EMPTY_PATH)? != entry.mount_id {
        return Err(LocalFileScanError::MountBoundary);
    }

    let mut content = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut readable = std::fs::File::from(readable);
    while content.len() < max_read {
        if is_cancelled() {
            return Err(LocalFileScanError::Cancelled);
        }
        let count = (max_read - content.len()).min(buffer.len());
        let read = readable
            .read(&mut buffer[..count])
            .map_err(|_| LocalFileScanError::ReadFailed)?;
        if read == 0 {
            break;
        }
        content.extend_from_slice(&buffer[..read]);
    }

    after_read();
    let after_read_stat = fstat(&readable).map_err(|_| LocalFileScanError::EntryChanged)?;
    if !same_file_observation(&before_read, &after_read_stat, entry)
        || after_read_stat.st_mode & DIRECTORY_TYPE_MASK != 0o100000
    {
        return Err(LocalFileScanError::EntryChanged);
    }
    let (current_parent, current_leaf) = open_entry_parent(selection, entry)?;
    let original_parent = fstat(&parent).map_err(|_| LocalFileScanError::EntryChanged)?;
    let current_parent_stat =
        fstat(&current_parent).map_err(|_| LocalFileScanError::EntryChanged)?;
    if original_parent.st_dev != current_parent_stat.st_dev
        || original_parent.st_ino != current_parent_stat.st_ino
    {
        return Err(LocalFileScanError::EntryChanged);
    }
    ensure_entry_name_matches(&current_parent, &current_leaf, entry)?;
    selection
        .revalidate()
        .map_err(|_| LocalFileScanError::RootChanged)?;
    if content.len() > max_bytes {
        return Err(LocalFileScanError::BudgetExceeded);
    }
    Ok(content)
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn excluded_root_entry(name: &[u8]) -> bool {
    let normalized = name.iter().map(u8::to_ascii_lowercase).collect::<Vec<_>>();
    const EXCLUDED_DIRECTORIES: [&[u8]; 11] = [
        b".git",
        b".svn",
        b".hg",
        b"node_modules",
        b"target",
        b"dist",
        b"coverage",
        b".venv",
        b".ssh",
        b".aws",
        b"credentials",
    ];
    if EXCLUDED_DIRECTORIES.contains(&normalized.as_slice()) {
        return true;
    }
    normalized == b".env"
        || normalized.starts_with(b".env.")
        || normalized.ends_with(b".pem")
        || normalized.ends_with(b".p12")
        || normalized.ends_with(b".pfx")
        || normalized == b"id_rsa"
        || normalized == b"id_ed25519"
        || normalized.ends_with(b".key")
        || normalized
            .windows(b"credentials".len())
            .any(|part| part == b"credentials")
}

#[cfg(target_os = "linux")]
fn verify_procfs_directory(
    directory: &impl rustix::fd::AsFd,
    proc_super_magic: i64,
) -> Result<(), LocalFileScanError> {
    use rustix::fs::{fstat, fstatfs};

    let metadata = fstat(directory).map_err(|_| LocalFileScanError::ReadFailed)?;
    let filesystem = fstatfs(directory).map_err(|_| LocalFileScanError::ReadFailed)?;
    if metadata.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
        || filesystem.f_type as i64 != proc_super_magic
    {
        return Err(LocalFileScanError::ReadFailed);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn open_entry_parent(
    selection: &OpenedDirectorySelection,
    entry: &LocalFileScanEntry,
) -> Result<(rustix::fd::OwnedFd, std::ffi::OsString), LocalFileScanError> {
    use rustix::fs::{AtFlags, Mode, OFlags, fstat, openat, statat};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let mut components = entry.relative_locator.split(|byte| *byte == b'/');
    let first = components.next().ok_or(LocalFileScanError::EntryChanged)?;
    let mut current = openat(
        &selection.handle,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| LocalFileScanError::EntryChanged)?;
    let root_stat = fstat(&current).map_err(|_| LocalFileScanError::RootChanged)?;
    let (root_filesystem_instance_id, root_file_id) = selection.identity.unix_ids();
    if root_stat.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
        || root_stat.st_dev as u64 != root_filesystem_instance_id
        || root_stat.st_ino as u64 != root_file_id
    {
        return Err(LocalFileScanError::RootChanged);
    }
    if mount_id_at(&current, "", AtFlags::EMPTY_PATH)? != entry.mount_id {
        return Err(LocalFileScanError::MountBoundary);
    }

    let mut parts = vec![first];
    parts.extend(components);
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == b"." || *part == b".." || part.contains(&0))
    {
        return Err(LocalFileScanError::EntryChanged);
    }
    let leaf = parts.pop().ok_or(LocalFileScanError::EntryChanged)?;
    for component in parts {
        if mount_id_at(
            &current,
            std::ffi::OsStr::from_bytes(component),
            AtFlags::SYMLINK_NOFOLLOW,
        )? != entry.mount_id
        {
            return Err(LocalFileScanError::MountBoundary);
        }
        let before = statat(
            &current,
            std::ffi::OsStr::from_bytes(component),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|_| LocalFileScanError::EntryChanged)?;
        if before.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE {
            return Err(LocalFileScanError::EntryChanged);
        }
        let next = openat(
            &current,
            std::ffi::OsStr::from_bytes(component),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|_| LocalFileScanError::EntryChanged)?;
        let opened = fstat(&next).map_err(|_| LocalFileScanError::EntryChanged)?;
        if mount_id_at(&next, "", AtFlags::EMPTY_PATH)? != entry.mount_id {
            return Err(LocalFileScanError::MountBoundary);
        }
        let still_named = statat(
            &current,
            std::ffi::OsStr::from_bytes(component),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|_| LocalFileScanError::EntryChanged)?;
        if opened.st_mode & DIRECTORY_TYPE_MASK != DIRECTORY_TYPE
            || opened.st_dev != before.st_dev
            || opened.st_ino != before.st_ino
            || still_named.st_dev != opened.st_dev
            || still_named.st_ino != opened.st_ino
        {
            return Err(LocalFileScanError::EntryChanged);
        }
        if mount_id_at(
            &current,
            std::ffi::OsStr::from_bytes(component),
            AtFlags::SYMLINK_NOFOLLOW,
        )? != entry.mount_id
        {
            return Err(LocalFileScanError::MountBoundary);
        }
        current = next;
    }
    Ok((current, std::ffi::OsString::from_vec(leaf.to_vec())))
}

#[cfg(target_os = "linux")]
fn ensure_entry_name_matches(
    parent: &rustix::fd::OwnedFd,
    leaf: &std::ffi::OsStr,
    entry: &LocalFileScanEntry,
) -> Result<(), LocalFileScanError> {
    use rustix::fs::{AtFlags, statat};

    let named = statat(parent, leaf, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|_| LocalFileScanError::EntryChanged)?;
    if mount_id_at(parent, leaf, AtFlags::SYMLINK_NOFOLLOW)? != entry.mount_id {
        return Err(LocalFileScanError::MountBoundary);
    }
    if !matches_entry_identity(&named, entry) || named.st_mode & DIRECTORY_TYPE_MASK != 0o100000 {
        return Err(LocalFileScanError::EntryChanged);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn matches_entry_identity(metadata: &rustix::fs::Stat, entry: &LocalFileScanEntry) -> bool {
    metadata.st_dev == entry.identity.device_id && metadata.st_ino == entry.identity.file_id
}

#[cfg(target_os = "linux")]
fn same_file_observation(
    before: &rustix::fs::Stat,
    after: &rustix::fs::Stat,
    entry: &LocalFileScanEntry,
) -> bool {
    matches_entry_identity(after, entry)
        && before.st_size == after.st_size
        && before.st_mtime == after.st_mtime
        && before.st_mtime_nsec == after.st_mtime_nsec
        && before.st_ctime == after.st_ctime
        && before.st_ctime_nsec == after.st_ctime_nsec
}

#[cfg(target_os = "macos")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "scanner primitives are intentionally isolated until the durable WorldIndexer port is integrated"
    )
)]
pub(crate) fn scan_regular_files(
    _selection: &OpenedDirectorySelection,
    _limits: LocalFileScanLimits,
) -> Result<Vec<LocalFileScanEntry>, LocalFileScanError> {
    // macOS currently has no qualified metadata-only handle path in this adapter.
    // Fail closed rather than opening an attacker-swapped device or special file.
    Err(LocalFileScanError::UnsupportedPlatform)
}

/// Enumerates regular files beneath the verified Windows directory handle using
/// strictly handle-relative, no-reparse traversal (`NtCreateFile(RootDirectory + OBJ_DONT_REPARSE)`
/// and `GetFileInformationByHandleEx(FileFullDirectoryInfo)` in `windows-local-security`).
#[cfg(target_os = "windows")]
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
    let mut entries = Vec::new();
    visit_regular_files(selection, limits, || false, |entry| {
        entries.push(LocalFileScanEntry {
            relative_locator: entry.relative_locator.clone(),
            display_basename: entry.display_basename.clone(),
            identity: entry.identity,
            size_bytes: entry.size_bytes,
            modified_at: entry.modified_at.clone(),
        });
        Ok(())
    })?;
    Ok(entries)
}

#[cfg(target_os = "windows")]
pub(crate) fn visit_regular_files<F, C>(
    selection: &OpenedDirectorySelection,
    limits: LocalFileScanLimits,
    mut is_cancelled: C,
    mut visitor: F,
) -> Result<LocalFileScanSummary, LocalFileScanError>
where
    F: FnMut(&LocalFileScanEntry) -> Result<(), LocalFileScanError>,
    C: FnMut() -> bool,
{
    if limits.max_depth == 0
        || limits.max_depth > MAX_SCAN_DEPTH
        || limits.max_entries == 0
        || limits.max_entries > MAX_SCAN_ENTRIES
        || limits.max_locator_bytes == 0
        || limits.max_locator_bytes > MAX_SCAN_LOCATOR_BYTES
    {
        return Err(LocalFileScanError::InvalidLimits);
    }
    if is_cancelled() {
        return Err(LocalFileScanError::Cancelled);
    }
    selection
        .revalidate()
        .map_err(|_| LocalFileScanError::RootChanged)?;

    let scanned = selection
        .handle
        .scan_regular_files_without_reparse_bounded(limits.max_depth, limits.max_entries)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidInput {
                LocalFileScanError::InvalidLimits
            } else if error.to_string().contains("budget exceeded") {
                LocalFileScanError::BudgetExceeded
            } else {
                LocalFileScanError::ReadFailed
            }
        })?;

    let mut summary = LocalFileScanSummary::default();
    let mut visited_path_bytes = 0usize;
    for item in scanned {
        if is_cancelled() {
            return Err(LocalFileScanError::Cancelled);
        }
        if item
            .relative_path
            .split('/')
            .any(|segment| excluded_root_entry(segment.as_bytes()))
        {
            continue;
        }
        let locator_bytes = item.relative_path.into_bytes();
        visited_path_bytes = visited_path_bytes
            .checked_add(locator_bytes.len())
            .filter(|total| *total <= limits.max_locator_bytes)
            .ok_or(LocalFileScanError::BudgetExceeded)?;

        let display_basename = item
            .file_name
            .chars()
            .map(|ch| if ch.is_control() { '\u{fffd}' } else { ch })
            .collect();
        let entry = LocalFileScanEntry {
            relative_locator: locator_bytes,
            display_basename,
            identity: RawLocalFileIdentity {
                volume_serial_number: item.volume_serial_number,
                file_id: item.file_id,
            },
            size_bytes: item.size_bytes,
            modified_at: windows_filetime_to_rfc3339(item.modified_filetime),
        };
        summary.entries_visited = summary
            .entries_visited
            .checked_add(1)
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        summary.files_visited = summary
            .files_visited
            .checked_add(1)
            .ok_or(LocalFileScanError::BudgetExceeded)?;
        visitor(&entry)?;
    }

    if is_cancelled() {
        return Err(LocalFileScanError::Cancelled);
    }
    selection
        .revalidate()
        .map_err(|_| LocalFileScanError::RootChanged)?;
    Ok(summary)
}

#[cfg(target_os = "windows")]
fn windows_filetime_to_rfc3339(filetime_100ns: i64) -> Option<String> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    const WINDOWS_TO_UNIX_EPOCH_100NS: i128 = 116_444_736_000_000_000;
    if filetime_100ns <= 0 {
        return None;
    }
    let unix_nanos = (i128::from(filetime_100ns) - WINDOWS_TO_UNIX_EPOCH_100NS).checked_mul(100)?;
    OffsetDateTime::from_unix_timestamp_nanos(unix_nanos)
        .ok()?
        .format(&Rfc3339)
        .ok()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn display_basename(name_bytes: &[u8]) -> String {
    use std::os::unix::ffi::OsStrExt;

    std::ffi::OsStr::from_bytes(name_bytes)
        .to_string_lossy()
        .chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

