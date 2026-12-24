#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    #[cfg(target_os = "linux")]
    use super::file_metadata_open_flags;
    use super::{
        LocalDirectoryError, LocalFileScanError, LocalFileScanLimits, open_selected_directory,
        read_bounded_file, read_bounded_file_with_cancel, read_bounded_file_with_hooks,
        scan_regular_files, visit_regular_files,
    };
    use std::{fs, path::Path};
    use tempfile::tempdir;

    #[test]
    fn selected_directory_opens_and_revalidates_the_same_handle_identity() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");

        let opened = open_selected_directory(&selected).expect("open selected directory");
        opened
            .revalidate()
            .expect("same directory identity remains");
        assert_eq!(opened.display_name(), "selected");
        assert!(format!("{opened:?}").contains("<private>"));
    }

    #[test]
    fn selected_directory_rejects_relative_parent_and_filesystem_root_paths() {
        let relative = Path::new("relative");
        assert_eq!(
            open_selected_directory(relative).unwrap_err(),
            LocalDirectoryError::InvalidSelection
        );

        let root = tempdir().expect("temporary directory");
        let traversal = root.path().join("child/../child");
        fs::create_dir(root.path().join("child")).expect("create child");
        assert_eq!(
            open_selected_directory(&traversal).unwrap_err(),
            LocalDirectoryError::InvalidSelection
        );
        assert_eq!(
            open_selected_directory(Path::new("/")).unwrap_err(),
            LocalDirectoryError::InvalidSelection
        );
    }

    #[cfg(unix)]
    #[test]
    fn selected_directory_rejects_final_and_intermediate_symlinks() {
        use std::os::unix::fs::symlink;

        let root = tempdir().expect("temporary directory");
        let target = root.path().join("target");
        fs::create_dir(&target).expect("create target");
        let final_link = root.path().join("final-link");
        symlink(&target, &final_link).expect("create final symlink");
        assert_eq!(
            open_selected_directory(&final_link).unwrap_err(),
            LocalDirectoryError::InvalidSelection
        );

        let intermediate = root.path().join("intermediate");
        symlink(&root, &intermediate).expect("create intermediate symlink");
        let through_link = intermediate.join("target");
        assert_eq!(
            open_selected_directory(&through_link).unwrap_err(),
            LocalDirectoryError::OpenFailed
        );
    }

    #[test]
    fn selected_directory_revalidation_detects_replacement_at_saved_path() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        let moved = root.path().join("moved");
        fs::rename(&selected, &moved).expect("move original directory");
        fs::create_dir(&selected).expect("replace selected path");

        assert_eq!(
            opened.revalidate(),
            Err(LocalDirectoryError::IdentityChanged)
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn saved_directory_reopen_stops_when_deadline_expires_between_components() {
        use std::cell::Cell;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let checks = Cell::new(0);

        let result = super::reopen_saved_directory_with_cancel(
            opened.private_locator(),
            opened.display_name(),
            || {
                let count = checks.get() + 1;
                checks.set(count);
                count == 4
            },
        );

        assert_eq!(
            result.unwrap_err(),
            LocalDirectoryError::ScanDeadlineExceeded
        );
        assert_eq!(checks.get(), 4, "the walker stops at the expired component");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn failed_directory_io_maps_to_deadline_only_after_expiration() {
        let mut active = || false;
        assert_eq!(
            super::map_failed_directory_io(&mut active),
            LocalDirectoryError::OpenFailed
        );

        let mut expired = || true;
        assert_eq!(
            super::map_failed_directory_io(&mut expired),
            LocalDirectoryError::ScanDeadlineExceeded
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_lists_nested_regular_files_without_exposing_private_locators_in_debug() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir(selected.join("nested")).expect("create nested directory");
        fs::write(selected.join("top.txt"), b"top").expect("write top file");
        fs::write(selected.join("nested/secret-name.txt"), b"nested").expect("write nested file");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(4, 20, 4096))
            .expect("scan selected directory");
        let mut locators = entries
            .iter()
            .map(|entry| entry.relative_locator.as_slice())
            .collect::<Vec<_>>();
        locators.sort_unstable();

        assert_eq!(
            locators,
            vec![b"nested/secret-name.txt".as_slice(), b"top.txt"]
        );
        let nested = entries
            .iter()
            .find(|entry| entry.display_basename == "secret-name.txt")
            .expect("nested file entry");
        assert_eq!(nested.size_bytes, 6);
        assert!(!format!("{nested:?}").contains("secret-name.txt"));
    }

    #[cfg(all(target_os = "linux", unix))]
    #[test]
    fn scan_skips_symlinked_files_and_directories_that_point_outside_the_root() {
        use std::os::unix::fs::symlink;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        let outside = root.path().join("outside");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir(&outside).expect("create outside directory");
        fs::write(selected.join("inside.txt"), b"inside").expect("write in-root file");
        fs::write(outside.join("secret.txt"), b"outside secret").expect("write outside file");
        symlink(outside.join("secret.txt"), selected.join("linked-file.txt"))
            .expect("create file symlink");
        symlink(&outside, selected.join("linked-directory")).expect("create directory symlink");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(4, 20, 4096))
            .expect("scan selected directory");

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].relative_locator, b"inside.txt");
        assert_eq!(entries[0].display_basename, "inside.txt");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn metadata_scan_preserves_file_modification_time_without_reading_content() {
        use std::time::UNIX_EPOCH;
        use time::{OffsetDateTime, format_description::well_known::Rfc3339};

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        let file_path = selected.join("observed.txt");
        fs::write(&file_path, b"metadata only").expect("write test file");
        let metadata = fs::metadata(&file_path).expect("read filesystem metadata");
        let duration = metadata
            .modified()
            .expect("file modification time")
            .duration_since(UNIX_EPOCH)
            .expect("temporary file timestamp is after the epoch");
        let expected = OffsetDateTime::from_unix_timestamp_nanos(duration.as_nanos() as i128)
            .expect("timestamp fits the supported range")
            .format(&Rfc3339)
            .expect("timestamp serializes");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let mut observed = None;
        super::visit_regular_files(
            &opened,
            LocalFileScanLimits::new(4, 20, 4096),
            || false,
            |entry| {
                observed = Some((entry.size_bytes(), entry.modified_at().map(str::to_owned)));
                Ok(())
            },
        )
        .expect("scan selected directory");

        assert_eq!(
            observed,
            Some((b"metadata only".len() as u64, Some(expected)))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn file_modified_at_checks_nanosecond_range_and_handles_pre_epoch_times() {
        assert_eq!(
            super::file_modified_at(-1, 500_000_000).as_deref(),
            Some("1969-12-31T23:59:59.5Z")
        );
        assert_eq!(
            super::file_modified_at(1, 999_999_999).as_deref(),
            Some("1970-01-01T00:00:01.999999999Z")
        );
        assert_eq!(super::file_modified_at(1, 1_000_000_000), None);
        assert_eq!(super::file_modified_at(i64::MAX, 0), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn streaming_scan_stops_when_an_open_descendant_directory_moves_outside_root() {
        use std::cell::Cell;

        let parent = tempdir().expect("temporary directory");
        let selected = parent.path().join("selected");
        let outside = parent.path().join("outside");
        let nested = selected.join("nested");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir(&outside).expect("create sibling outside directory");
        fs::create_dir(&nested).expect("create nested directory");
        fs::write(nested.join("first.txt"), b"first").expect("write first file");
        fs::write(nested.join("second.txt"), b"second").expect("write second file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let observed = Cell::new(0);
        let detached = Cell::new(false);

        let result = super::visit_regular_files(
            &opened,
            LocalFileScanLimits::new(4, 20, 4096),
            || {
                if observed.get() > 0 && !detached.get() {
                    fs::rename(&nested, outside.join("detached"))
                        .expect("move open descendant outside the selected root");
                    detached.set(true);
                }
                false
            },
            |_| {
                observed.set(observed.get() + 1);
                Ok(())
            },
        );

        assert!(detached.get(), "the deterministic race must occur");
        assert_eq!(result, Err(LocalFileScanError::EntryChanged));
        assert_eq!(observed.get(), 1, "no file is visited after detachment");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_does_not_count_or_visit_entries_detached_after_parent_verification() {
        use std::cell::Cell;

        let parent = tempdir().expect("temporary directory");
        let selected = parent.path().join("selected");
        let outside = parent.path().join("outside");
        let nested = selected.join("nested");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir(&outside).expect("create sibling outside directory");
        fs::create_dir(&nested).expect("create nested directory");
        fs::write(nested.join("private-outside.txt"), b"outside").expect("write nested file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let progress = Cell::new(super::LocalFileScanSummary::default());
        let hook_calls = Cell::new(0);
        let detached = Cell::new(false);
        let observed_files = Cell::new(0);
        let mut cancelled = || false;
        let mut report_progress = |snapshot| progress.set(snapshot);
        let mut detach_after_parent_check = || {
            let call = hook_calls.get();
            hook_calls.set(call + 1);
            if call == 1 {
                fs::rename(&nested, outside.join("detached"))
                    .expect("move the verified descendant outside the selected root");
                detached.set(true);
            }
        };

        let result = super::scan_regular_files_inner(
            &opened,
            LocalFileScanLimits::new(4, 20, 4096),
            &mut cancelled,
            &mut report_progress,
            &mut detach_after_parent_check,
            &mut |_| {
                observed_files.set(observed_files.get() + 1);
                Ok(())
            },
        );

        assert!(detached.get(), "the deterministic race must occur");
        assert_eq!(result, Err(LocalFileScanError::EntryChanged));
        assert_eq!(observed_files.get(), 0, "off-tree file is never visited");
        assert_eq!(
            progress.get(),
            super::LocalFileScanSummary {
                entries_visited: 1,
                files_visited: 0,
            },
            "off-tree entries do not inflate partial progress",
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn streaming_scan_reports_monotonic_counts_when_cancelled() {
        use std::cell::Cell;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("first.txt"), b"first").expect("write first file");
        fs::write(selected.join("second.txt"), b"second").expect("write second file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let progress = Cell::new(super::LocalFileScanSummary::default());

        let result = super::visit_regular_files_with_progress(
            &opened,
            LocalFileScanLimits::new(4, 20, 4096),
            || progress.get().files_visited >= 1,
            |_| Ok(()),
            |snapshot| progress.set(snapshot),
        );

        assert_eq!(result, Err(LocalFileScanError::Cancelled));
        assert_eq!(progress.get().entries_visited, 1);
        assert_eq!(progress.get().files_visited, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_prunes_sensitive_and_generated_paths_before_opening_entries() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        for excluded in [
            ".git",
            ".venv",
            "node_modules",
            "target",
            "dist",
            ".ssh",
            ".aws",
        ] {
            fs::create_dir_all(selected.join(excluded)).expect("create excluded directory");
            fs::write(selected.join(excluded).join("payload.txt"), b"private")
                .expect("write excluded payload");
        }
        for excluded in [
            ".env",
            ".env.local",
            "id_rsa",
            "client.pem",
            "bundle.p12",
            "identity.pfx",
            "signing.key",
            "cloud-credentials.json",
        ] {
            fs::write(selected.join(excluded), b"private").expect("write excluded sensitive file");
        }
        fs::write(selected.join("README.txt"), b"ordinary file").expect("write ordinary file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let mut visited = Vec::new();

        let summary = super::visit_regular_files(
            &opened,
            LocalFileScanLimits::new(8, 128, 16 * 1024),
            || false,
            |entry| {
                visited.push(entry.relative_locator().to_vec());
                Ok(())
            },
        )
        .expect("complete bounded traversal");

        assert_eq!(visited, vec![b"README.txt".to_vec()]);
        assert_eq!(summary.files_visited, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_counts_resolved_entry_types_but_only_observes_regular_files() {
        use std::os::unix::fs::symlink;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir(selected.join("nested")).expect("create nested directory");
        fs::write(selected.join("nested/inside.txt"), b"inside")
            .expect("write nested regular file");
        fs::write(selected.join("regular.txt"), b"regular").expect("write regular file");

        let outside_target = root.path().join("outside-secret.txt");
        fs::write(&outside_target, b"must not be followed").expect("write outside target");
        symlink(&outside_target, selected.join("outside-link"))
            .expect("create final-component symlink");

        let selected_handle = rustix::fs::open(
            &selected,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .expect("open selected directory for nonblocking FIFO creation");
        rustix::fs::mkfifoat(&selected_handle, "pipe", rustix::fs::Mode::RWXU)
            .expect("create special FIFO entry");

        fs::create_dir(selected.join(".git")).expect("create excluded generated directory");
        fs::write(selected.join(".git/payload.txt"), b"excluded")
            .expect("write excluded generated payload");
        fs::write(selected.join(".env"), b"excluded secret").expect("write excluded secret file");

        let opened = open_selected_directory(&selected).expect("open selected directory");
        let mut visited = Vec::new();
        let summary = visit_regular_files(
            &opened,
            LocalFileScanLimits::new(8, 7, 4096),
            || false,
            |entry| {
                visited.push(entry.relative_locator().to_vec());
                Ok(())
            },
        )
        .expect("scan resolves directory, symlink object, FIFO, and regular files safely");

        visited.sort_unstable();
        assert_eq!(
            visited,
            vec![b"nested/inside.txt".to_vec(), b"regular.txt".to_vec()],
            "only regular files reach the file visitor"
        );
        assert_eq!(summary.entries_visited, 5);
        assert_eq!(summary.files_visited, 2);

        let budget_result = visit_regular_files(
            &opened,
            LocalFileScanLimits::new(8, 6, 4096),
            || false,
            |_| Ok(()),
        );
        assert_eq!(
            budget_result,
            Err(LocalFileScanError::BudgetExceeded),
            "the excluded .git and .env names consume the internal seven-entry budget"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_fails_closed_when_depth_entry_or_path_budgets_are_exceeded() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir_all(selected.join("one/two")).expect("create nested directories");
        fs::write(selected.join("one/two/file.txt"), b"file").expect("write nested file");
        fs::write(selected.join("short.txt"), b"short").expect("write root file");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        let depth_error = scan_regular_files(&opened, LocalFileScanLimits::new(1, 20, 4096))
            .expect_err("depth limit should reject an incomplete scan");
        assert_eq!(depth_error, LocalFileScanError::BudgetExceeded);

        let entry_error = scan_regular_files(&opened, LocalFileScanLimits::new(4, 1, 4096))
            .expect_err("entry limit should reject an incomplete scan");
        assert_eq!(entry_error, LocalFileScanError::BudgetExceeded);

        let path_error = scan_regular_files(&opened, LocalFileScanLimits::new(4, 20, 4))
            .expect_err("path limit should reject an incomplete scan");
        assert_eq!(path_error, LocalFileScanError::BudgetExceeded);

        assert!(matches!(
            scan_regular_files(&opened, LocalFileScanLimits::new(0, 20, 4096)),
            Err(LocalFileScanError::InvalidLimits)
        ));
        assert!(matches!(
            scan_regular_files(&opened, LocalFileScanLimits::new(65, 20, 4096)),
            Err(LocalFileScanError::InvalidLimits)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_rejects_entry_limit_above_retained_descriptor_cap() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        assert!(matches!(
            scan_regular_files(&opened, LocalFileScanLimits::new(4, 65, 4096)),
            Err(LocalFileScanError::InvalidLimits)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn streaming_scan_rejects_entry_and_locator_budgets_above_hard_bounds() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        assert_eq!(
            super::visit_regular_files(
                &opened,
                LocalFileScanLimits::new(super::MAX_SCAN_DEPTH, super::MAX_SCAN_ENTRIES + 1, 1),
                || false,
                |_| Ok(()),
            ),
            Err(LocalFileScanError::InvalidLimits)
        );
        assert_eq!(
            super::visit_regular_files(
                &opened,
                LocalFileScanLimits::new(
                    super::MAX_SCAN_DEPTH,
                    1,
                    super::MAX_SCAN_LOCATOR_BYTES + 1,
                ),
                || false,
                |_| Ok(()),
            ),
            Err(LocalFileScanError::InvalidLimits)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn streaming_scan_processes_more_than_sixty_four_files_with_bounded_descriptors() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        for index in 0..96 {
            let directory = selected.join(format!("directory-{index:03}"));
            fs::create_dir(&directory).expect("create child directory");
            fs::write(directory.join("file.txt"), b"data").expect("write file");
        }
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let selected = selected.canonicalize().expect("canonicalize selected root");
        let selected_descriptors = || {
            fs::read_dir("/proc/self/fd")
                .expect("list descriptors")
                .filter_map(Result::ok)
                .filter_map(|entry| fs::read_link(entry.path()).ok())
                .filter(|target| target.starts_with(&selected))
                .count()
        };
        let baseline_fds = selected_descriptors();
        let mut peak_fds = baseline_fds;
        let mut processed = 0;

        let summary = super::visit_regular_files(
            &opened,
            LocalFileScanLimits::new(4, 512, 32 * 1024),
            || false,
            |entry| {
                let observed_fds = selected_descriptors();
                peak_fds = peak_fds.max(observed_fds);
                assert_eq!(
                    read_bounded_file(&opened, entry, 16).expect("read pinned file"),
                    b"data"
                );
                processed += 1;
                Ok(())
            },
        )
        .expect("complete streaming scan");

        assert_eq!(processed, 96);
        assert_eq!(summary.files_visited, 96);
        assert_eq!(summary.entries_visited, 192);
        assert!(
            peak_fds <= baseline_fds + 16,
            "selected-root descriptor count grew from {baseline_fds} to {peak_fds}"
        );
        let after_fds = selected_descriptors();
        assert_eq!(after_fds, baseline_fds);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn streaming_scan_cancellation_is_an_explicit_incomplete_result() {
        use std::cell::Cell;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        for index in 0..4 {
            fs::write(selected.join(format!("file-{index}.txt")), b"data").expect("write file");
        }
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let processed = Cell::new(0);

        let result = super::visit_regular_files(
            &opened,
            LocalFileScanLimits::new(4, 16, 4096),
            || processed.get() == 1,
            |_| {
                processed.set(processed.get() + 1);
                Ok(())
            },
        );

        assert_eq!(result, Err(LocalFileScanError::Cancelled));
        assert_eq!(processed.get(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_preserves_file_identity_when_the_file_is_renamed_within_the_root() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        let original = selected.join("before.txt");
        let renamed = selected.join("after.txt");
        fs::write(&original, b"same file").expect("write file");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        let before = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan before rename");
        fs::rename(&original, &renamed).expect("rename file");
        let after = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan after rename");

        assert_eq!(before.len(), 1);
        assert_eq!(after.len(), 1);
        assert_ne!(before[0].relative_locator, after[0].relative_locator);
        assert!(before[0].identity == after[0].identity);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn file_identity_open_uses_linux_path_only_flags() {
        let flags = file_metadata_open_flags();
        assert_eq!(
            flags,
            rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC | rustix::fs::OFlags::NOFOLLOW
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_read_returns_regular_file_bytes_and_rejects_over_limit() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("file.txt"), b"bounded content").expect("write file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan selected directory");

        assert_eq!(
            read_bounded_file(&opened, &entries[0], 64).expect("read pinned file"),
            b"bounded content"
        );
        assert_eq!(
            read_bounded_file(&opened, &entries[0], 4),
            Err(LocalFileScanError::BudgetExceeded)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_read_stops_after_cancellation_between_chunks() {
        use std::cell::Cell;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("large.txt"), vec![b'x'; 32 * 1024])
            .expect("write large test file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan selected directory");
        let checks = Cell::new(0);

        let result = read_bounded_file_with_cancel(&opened, &entries[0], 32 * 1024, || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        });

        assert_eq!(result, Err(LocalFileScanError::Cancelled));
        assert_eq!(checks.get(), 3, "no later chunk is read after cancellation");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_read_rejects_name_replaced_by_symlink_or_fifo_before_procfs_reopen() {
        use std::os::unix::fs::symlink;

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        let outside = root.path().join("outside.txt");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("file.txt"), b"pinned content").expect("write file");
        fs::write(&outside, b"outside content").expect("write outside file");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        for replacement in ["symlink", "fifo"] {
            fs::remove_file(selected.join("file.txt")).expect("remove scanned file");
            fs::write(selected.join("file.txt"), b"pinned content").expect("restore file");
            let entries = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
                .expect("scan selected directory");

            let result = read_bounded_file_with_hooks(
                &opened,
                &entries[0],
                64,
                || {
                    fs::remove_file(selected.join("file.txt")).expect("remove scanned name");
                    if replacement == "symlink" {
                        symlink(&outside, selected.join("file.txt")).expect("replace with symlink");
                    } else {
                        use rustix::fs::{Mode, OFlags, open};
                        let parent = open(
                            &selected,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                            Mode::empty(),
                        )
                        .expect("open selected directory");
                        rustix::fs::mkfifoat(&parent, "file.txt", Mode::RWXU)
                            .expect("replace with fifo");
                    }
                },
                || {},
            );

            assert_eq!(result, Err(LocalFileScanError::EntryChanged));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_read_rejects_name_replaced_after_content_read() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("file.txt"), b"pinned content").expect("write file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan selected directory");

        let result = read_bounded_file_with_hooks(
            &opened,
            &entries[0],
            64,
            || {},
            || {
                fs::remove_file(selected.join("file.txt")).expect("remove scanned name");
                fs::write(selected.join("file.txt"), b"replacement").expect("replace scanned name");
            },
        );

        assert_eq!(result, Err(LocalFileScanError::EntryChanged));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_read_rejects_detectable_in_place_mutation_during_read() {
        use std::os::unix::fs::MetadataExt;
        use std::time::{Duration, SystemTime};

        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        let file = selected.join("file.txt");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(&file, b"original").expect("write file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan selected directory");

        let result = read_bounded_file_with_hooks(
            &opened,
            &entries[0],
            64,
            || {},
            || {
                let before = fs::metadata(&file).expect("read original metadata");
                fs::write(&file, b"mutated!").expect("mutate same file in place");
                let content_file = fs::File::open(&file).expect("open mutated file");
                let distinct_modified_time =
                    SystemTime::UNIX_EPOCH + Duration::from_secs(4_102_444_800);
                content_file
                    .set_times(fs::FileTimes::new().set_modified(distinct_modified_time))
                    .expect("set a distinct modification time");
                let after = fs::metadata(&file).expect("read mutated metadata");
                assert_eq!(before.dev(), after.dev());
                assert_eq!(before.ino(), after.ino());
                assert_eq!(before.len(), after.len());
                assert_ne!(
                    before.modified().expect("original modified time"),
                    after.modified().expect("mutated modified time")
                );
            },
        );

        assert_eq!(result, Err(LocalFileScanError::EntryChanged));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_read_rejects_root_replacement_during_read() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("file.txt"), b"pinned content").expect("write file");
        let opened = open_selected_directory(&selected).expect("open selected directory");
        let entries = scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024))
            .expect("scan selected directory");

        let moved = root.path().join("moved");
        let result = read_bounded_file_with_hooks(
            &opened,
            &entries[0],
            64,
            || {},
            || {
                fs::rename(&selected, &moved).expect("move selected root");
                fs::create_dir(&selected).expect("replace selected root");
            },
        );

        assert_eq!(result, Err(LocalFileScanError::RootChanged));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn scan_fails_closed_without_a_safe_metadata_only_file_handle() {
        let root = tempdir().expect("temporary directory");
        let selected = root.path().join("selected");
        fs::create_dir(&selected).expect("create selected directory");
        fs::write(selected.join("file.txt"), b"file").expect("write file");
        let opened = open_selected_directory(&selected).expect("open selected directory");

        assert!(matches!(
            scan_regular_files(&opened, LocalFileScanLimits::new(2, 10, 1024)),
            Err(LocalFileScanError::UnsupportedPlatform)
        ));
    }
}

include!("../local_filesystem_tests.rs");
