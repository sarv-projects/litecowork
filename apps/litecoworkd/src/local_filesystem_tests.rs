#[cfg(test)]
mod windows_reparse_guard_tests {
    use super::windows_directory_entry_is_traversable;

    #[test]
    fn windows_root_walker_never_traverses_reparse_points() {
        const DIRECTORY: u32 = 0x0000_0010;
        const REPARSE_POINT: u32 = 0x0000_0400;

        assert!(windows_directory_entry_is_traversable(DIRECTORY));
        assert!(!windows_directory_entry_is_traversable(
            DIRECTORY | REPARSE_POINT
        ));
        assert!(!windows_directory_entry_is_traversable(REPARSE_POINT));
        assert!(!windows_directory_entry_is_traversable(0));
    }
}

/// The decoder is the only place a stored WorkspaceRoot locator becomes a path, and the
/// agent launch path depends on it resolving the directory the user actually attached. It
/// must accept exactly the two canonical encodings and refuse everything else rather than
/// guess, because a guess would spawn a process in a directory the user never authorized.
#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod workspace_root_locator_tests {
    use super::{
        MAX_DECODED_LOCATOR_PATH_BYTES, URL_SAFE_NO_PAD, decode_workspace_root_locator_path,
    };
    use base64::Engine as _;
    #[cfg(any(unix, target_os = "windows"))]
    use std::path::PathBuf;

    #[cfg(unix)]
    fn unix_locator(path_bytes: &[u8]) -> String {
        format!("unix-path-b64:{}", URL_SAFE_NO_PAD.encode(path_bytes))
    }

    fn windows_locator(text: &str) -> String {
        let bytes = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        format!("windows-path-u16le-b64:{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    #[cfg(unix)]
    #[test]
    fn a_canonical_unix_locator_decodes_to_the_absolute_path_it_names() {
        let locator = unix_locator(b"/home/forge/selected-root");

        assert_eq!(
            decode_workspace_root_locator_path(&locator),
            Some(PathBuf::from("/home/forge/selected-root"))
        );
        assert_eq!(
            decode_workspace_root_locator_path(&unix_locator(b"/")),
            Some(PathBuf::from("/"))
        );
    }

    #[test]
    fn an_unknown_scheme_or_empty_value_is_refused() {
        for refused in [
            "",
            "unix-path-b64:",
            "windows-path-u16le-b64:",
            "/home/forge/selected-root",
            "file:///home/forge/selected-root",
            "unix-path:",
            "UNIX-PATH-B64:L3RtcA",
        ] {
            assert_eq!(
                decode_workspace_root_locator_path(refused),
                None,
                "{refused} is not a locator this daemon writes"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_or_non_canonical_encoding_is_refused_rather_than_guessed() {
        assert_eq!(
            decode_workspace_root_locator_path(&unix_locator(b"relative/root")),
            None,
            "a relative locator must never resolve against the daemon's own directory"
        );
        assert_eq!(
            decode_workspace_root_locator_path(&unix_locator(b".")),
            None
        );
        // "Lw" is the canonical no-pad encoding of "/". "Lx" carries the same data bits
        // with non-zero padding bits, so it is not a form the writer can produce.
        assert_eq!(decode_workspace_root_locator_path("unix-path-b64:Lx"), None);
        assert_eq!(
            decode_workspace_root_locator_path(&format!(
                "unix-path-b64:{}==",
                URL_SAFE_NO_PAD.encode(b"/")
            )),
            None,
            "padded base64 is not the canonical form"
        );
        assert_eq!(
            decode_workspace_root_locator_path("unix-path-b64:!!!"),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_nul_byte_or_an_oversized_path_is_refused() {
        assert_eq!(
            decode_workspace_root_locator_path(&unix_locator(b"/tmp/\0root")),
            None,
            "an embedded NUL cannot name a directory"
        );

        let mut oversized = vec![b'a'; MAX_DECODED_LOCATOR_PATH_BYTES + 1];
        oversized[0] = b'/';
        assert_eq!(
            decode_workspace_root_locator_path(&unix_locator(&oversized)),
            None
        );
        assert_eq!(
            decode_workspace_root_locator_path(&format!("unix-path-b64:{}", "A".repeat(45 * 1024))),
            None,
            "an oversized encoding is refused before it is decoded"
        );
    }

    #[test]
    fn a_malformed_windows_locator_is_refused() {
        assert_eq!(
            decode_workspace_root_locator_path(&format!(
                "windows-path-u16le-b64:{}",
                URL_SAFE_NO_PAD.encode([0x43_u8, 0x00, 0x3a])
            )),
            None,
            "an odd byte count cannot be UTF-16 code units"
        );
        assert_eq!(
            decode_workspace_root_locator_path(&windows_locator("C:\0:\\root")),
            None,
            "an embedded NUL unit cannot name a directory"
        );
        let unpaired_surrogate = URL_SAFE_NO_PAD.encode(0xd800_u16.to_le_bytes());
        assert_eq!(
            decode_workspace_root_locator_path(&format!(
                "windows-path-u16le-b64:{unpaired_surrogate}"
            )),
            None,
            "an unpaired surrogate is not a path"
        );
        assert_eq!(
            decode_workspace_root_locator_path(&windows_locator("relative-root")),
            None
        );
        assert_eq!(
            decode_workspace_root_locator_path(&windows_locator("\\rooted-without-drive")),
            None
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_drive_rooted_windows_locator_decodes_on_windows() {
        assert_eq!(
            decode_workspace_root_locator_path(&windows_locator("C:\\Users\\forge\\root")),
            Some(PathBuf::from("C:\\Users\\forge\\root"))
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_workspace_root_revalidation_tests {
    use super::{open_selected_directory, reopen_saved_directory};
    use base64::Engine as _;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;

    #[test]
    fn windows_workspace_root_selection_and_restart_reopen_preserve_identity() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let selected = temporary.path().join("selected");
        fs::create_dir(&selected).expect("create selected folder");

        let opened = open_selected_directory(&selected)
            .expect("open a local Windows folder through a verified handle");
        let identity = opened.identity();
        assert_eq!(identity.platform_kind(), "WINDOWS_VOLUME_FILE_ID_128");
        let binding = identity.binding_record(
            "root-1".to_owned(),
            "runtime-1".to_owned(),
            "incarnation-1".to_owned(),
            "2026-10-17T00:00:00Z".to_owned(),
        );
        assert_eq!(binding.platform_kind, "WINDOWS_VOLUME_FILE_ID_128");
        assert_eq!(binding.raw_filesystem_instance_id.len(), 16);
        assert!(
            binding
                .raw_filesystem_instance_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(binding.raw_file_id.len(), 32);
        assert!(
            binding
                .raw_file_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert!(binding.raw_volume_id.is_none());
        assert!(binding.raw_generation.is_none());
        assert!(identity.matches_binding(&binding));
        let encoded_path = opened
            .private_locator()
            .strip_prefix("windows-path-u16le-b64:")
            .expect("Windows locator prefix");
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded_path)
            .expect("canonical base64url locator");
        let expected: Vec<u8> = selected
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decoded, expected);
        opened
            .revalidate()
            .expect("the selected folder still resolves to the open identity");
        let reopened = reopen_saved_directory(opened.private_locator(), opened.display_name())
            .expect("restart reopen uses the private no-reparse locator");
        assert!(reopened.identity() == identity);
        assert!(reopened.identity().matches_binding(&binding));
    }

    #[test]
    fn windows_workspace_root_revalidation_rejects_path_replacement() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let selected = temporary.path().join("selected");
        let moved = temporary.path().join("moved");
        fs::create_dir(&selected).expect("create selected folder");
        let opened = open_selected_directory(&selected).expect("open selected folder");
        fs::rename(&selected, &moved).expect("move the original directory");
        fs::create_dir(&selected).expect("replace selected path");
        assert!(opened.revalidate().is_err());
        let replacement = open_selected_directory(&selected).expect("open replacement folder");
        assert!(opened.identity() != replacement.identity());
    }

    #[test]
    fn windows_workspace_root_locator_rejects_noncanonical_and_invalid_utf16() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let selected = temporary.path().join("selected");
        fs::create_dir(&selected).expect("create selected folder");
        let opened = open_selected_directory(&selected).expect("open selected folder");
        let name = opened.display_name();
        for locator in [
            "windows-path-u16le-b64:AA==", // padded/noncanonical base64url
            "windows-path-u16le-b64:AA",   // odd UTF-16 byte count
            "windows-path-u16le-b64:AAE",  // malformed UTF-16 path
        ] {
            assert!(reopen_saved_directory(locator, name).is_err());
        }
    }

    #[test]
    fn windows_scan_regular_files_discovers_nested_files_with_relative_paths_and_metadata() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let selected = temporary.path().join("selected");
        fs::create_dir_all(selected.join("nested").join("deep"))
            .expect("create nested directories");
        fs::write(selected.join("top.txt"), b"top").expect("write top file");
        fs::write(selected.join("nested").join("deep").join("secret-name.txt"), b"nested")
            .expect("write nested file");
        fs::write(selected.join(".env"), b"excluded-secret").expect("write excluded file");

        let opened = open_selected_directory(&selected).expect("open selected folder");
        let entries = super::scan_regular_files(&opened, super::LocalFileScanLimits::new(8, 64, 4096))
            .expect("scan regular files on Windows without reparse");

        let mut locators = entries
            .iter()
            .map(|entry| entry.relative_locator())
            .collect::<Vec<_>>();
        locators.sort_unstable();

        assert_eq!(
            locators,
            vec![
                b"nested/deep/secret-name.txt".as_slice(),
                b"top.txt".as_slice(),
            ]
        );
        let nested = entries
            .iter()
            .find(|entry| entry.display_basename() == "secret-name.txt")
            .expect("nested regular file entry");
        assert_eq!(nested.size_bytes(), 6);
        assert_ne!(nested.identity().file_id(), [0u8; 16]);
        assert!(nested.identity().volume_serial_number() != 0);
        assert!(nested.modified_at().is_some());
        assert!(!format!("{nested:?}").contains("secret-name.txt"));
    }

    #[test]
    fn windows_scan_regular_files_skips_junctions_and_never_traverses_outside_root() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let selected = temporary.path().join("selected");
        let outside = temporary.path().join("outside");
        fs::create_dir(&selected).expect("create selected folder");
        fs::create_dir(&outside).expect("create outside folder");
        fs::write(selected.join("inside.txt"), b"inside").expect("write in-root file");
        fs::write(outside.join("secret.txt"), b"outside-secret").expect("write outside file");

        let junction = selected.join("linked-directory");
        let mklink = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .expect("create Windows directory junction");
        assert!(mklink.status.success(), "mklink /J failed");

        let opened = open_selected_directory(&selected).expect("open selected folder");
        let entries = super::scan_regular_files(&opened, super::LocalFileScanLimits::new(8, 64, 4096))
            .expect("scan selected folder containing junction");

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].relative_locator(), b"inside.txt");
        assert_eq!(entries[0].display_basename(), "inside.txt");
    }
}
