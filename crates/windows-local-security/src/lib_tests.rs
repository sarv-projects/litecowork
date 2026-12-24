#[cfg(test)]
mod tests {
    use super::{format_pipe_dacl, format_sid, parse_canonical_sid, pipe_path};

    #[test]
    fn accepts_and_formats_canonical_sid_values() {
        let sid = "S-1-5-21-123456789-987654321-1001";
        let (authority, subauthorities) = parse_canonical_sid(sid).expect("valid SID");
        assert_eq!(format_sid(authority, &subauthorities), sid);
        assert_eq!(parse_canonical_sid("S-1-0-0"), Some((0, vec![0])));
        assert_eq!(
            parse_canonical_sid("S-1-281474976710655-4294967295"),
            Some(((1_u64 << 48) - 1, vec![u32::MAX]))
        );
    }

    #[test]
    fn rejects_malformed_or_noncanonical_sid_values() {
        for invalid in [
            "",
            "S-2-5-18",
            "s-1-5-18",
            "S-1-05-18",
            "S-1-5-018",
            "S-1-281474976710656-1",
            "S-1-5-4294967296",
            "S-1-5-1-2-3-4-5-6-7-8-9-10-11-12-13-14-15-16",
            "S-1-5-1-trailing",
        ] {
            assert_eq!(parse_canonical_sid(invalid), None, "accepted {invalid}");
        }
    }

    #[test]
    fn formats_a_protected_dacl_for_only_system_and_the_logon_sid() {
        assert_eq!(
            format_pipe_dacl("S-1-5-21-123456789-987654321-1001").as_deref(),
            Some("D:P(A;;GA;;;SY)(A;;GA;;;S-1-5-21-123456789-987654321-1001)"),
        );
        assert_eq!(format_pipe_dacl("S-1-5-invalid"), None);
    }

    #[test]
    fn local_pipe_names_cannot_select_another_namespace() {
        assert_eq!(
            pipe_path("litecowork-operator").unwrap(),
            r"\\.\pipe\litecowork-operator"
        );
        for invalid in [
            "",
            ".",
            "..",
            r"remote\pipe",
            "remote/pipe",
            r"\remote",
            "C:pipe",
            "nul\0byte",
        ] {
            assert!(pipe_path(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn operator_pipe_instance_limit_matches_shared_admission_contract() {
        assert_eq!(super::OPERATOR_PIPE_MAX_INSTANCES, 32);
    }

    #[cfg(windows)]
    #[test]
    fn write_through_file_replace_creates_and_replaces_with_the_exact_bytes() {
        use std::{
            fs,
            sync::atomic::{AtomicU64, Ordering},
        };

        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let directory = std::env::temp_dir().join(format!(
            "litecowork-durable-replace-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).expect("create unique temporary directory");
        let destination = directory.join("pending.json");
        let first_source = directory.join("first.tmp");
        fs::write(&first_source, b"first generation").expect("write first source");
        super::replace_file_write_through(&first_source, &destination)
            .expect("publish first generation");
        assert_eq!(
            fs::read(&destination).expect("read first generation"),
            b"first generation"
        );

        let second_source = directory.join("second.tmp");
        fs::write(&second_source, b"second generation").expect("write second source");
        super::replace_file_write_through(&second_source, &destination)
            .expect("replace generation");
        assert_eq!(
            fs::read(&destination).expect("read replacement"),
            b"second generation"
        );
        fs::remove_dir_all(directory).expect("remove temporary directory");
    }

    #[cfg(windows)]
    #[test]
    fn write_through_file_replace_failure_preserves_the_existing_destination() {
        use std::{
            fs,
            sync::atomic::{AtomicU64, Ordering},
        };

        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let directory = std::env::temp_dir().join(format!(
            "litecowork-durable-replace-failure-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).expect("create unique temporary directory");
        let destination = directory.join("pending.json");
        let missing_source = directory.join("missing.tmp");
        fs::write(&destination, b"previous generation").expect("write existing generation");

        assert!(super::replace_file_write_through(&missing_source, &destination).is_err());
        assert_eq!(
            fs::read(&destination).expect("existing generation remains readable"),
            b"previous generation"
        );

        fs::remove_dir_all(directory).expect("remove temporary directory");
    }
}

#[cfg(all(test, windows))]
mod contained_child_tests {
    use super::{
        ContainedChild, report_exit_only_after_job_empty, spawn_kill_on_drop_job,
        spawn_kill_on_drop_job_fail_before_assignment, wait_until_job_empty,
    };
    use std::{
        fs,
        io::Read,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0},
        System::Threading::{
            CREATE_BREAKAWAY_FROM_JOB, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    };

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};

            static SEQUENCE: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "litecowork-contained-process-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("create unique temporary directory");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const FIXTURE_MODE: &str = "LITECOWORK_JOB_OBJECT_FIXTURE_MODE";
    const FIXTURE_MARKER: &str = "LITECOWORK_JOB_OBJECT_FIXTURE_MARKER";

    fn fixture_command(mode: &str, marker: &std::path::Path) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
        command
            .args([
                "--exact",
                "contained_child_tests::fixture",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE_MODE, mode)
            .env(FIXTURE_MARKER, marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn wait_for_file(path: &std::path::Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if path.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("fixture did not create {:?}", path.file_name());
    }

    fn assert_windows_process_exits(process_id: u32) {
        // SAFETY: The process ID came from Child::id or the contained fixture.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, process_id) };
        if process.is_null() {
            // SAFETY: GetLastError reads the immediately preceding OpenProcess result.
            assert_eq!(unsafe { GetLastError() }, ERROR_INVALID_PARAMETER);
            return;
        }
        // SAFETY: The process handle is owned by this scope and grants SYNCHRONIZE only.
        let wait_result = unsafe { WaitForSingleObject(process, 2_000) };
        // SAFETY: `process` is a valid handle returned by OpenProcess.
        unsafe { CloseHandle(process) };
        assert_eq!(
            wait_result, WAIT_OBJECT_0,
            "process {process_id} survived Job termination"
        );
    }

    fn descendant_pid(marker: &std::path::Path) -> u32 {
        let pid_file = marker.with_extension("pid");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(contents) = fs::read_to_string(&pid_file)
                && let Ok(process_id) = contents.trim().parse()
            {
                return process_id;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("fixture did not write a complete descendant PID");
    }

    #[test]
    fn fixture() {
        let Ok(mode) = std::env::var(FIXTURE_MODE) else {
            return;
        };
        let marker = std::path::PathBuf::from(
            std::env::var_os(FIXTURE_MARKER).expect("fixture marker path"),
        );
        match mode.as_str() {
            "sentinel" => fs::write(marker, b"started").expect("write sentinel"),
            "grandchild" => {
                fs::write(marker.with_extension("pid"), std::process::id().to_string())
                    .expect("write descendant PID");
                thread::sleep(Duration::from_secs(60));
            }
            "spawner" => {
                println!("contained probe started");
                let descendant = fixture_command("grandchild", &marker)
                    .spawn()
                    .expect("spawn descendant");
                fs::write(marker.with_extension("pid"), descendant.id().to_string())
                    .expect("write descendant PID");
                thread::sleep(Duration::from_secs(60));
            }
            "exit-after-spawn" => {
                // Short-lived descendant: wait() uses CHILD_WAIT_QUIESCENCE_TIMEOUT
                // (60s). A 60s grandchild races that deadline and flakes as TimedOut.
                let descendant = fixture_command("short-grandchild", &marker)
                    .spawn()
                    .expect("spawn descendant");
                // Keep the direct child alive until the fixture has started; this
                // distinguishes a live descendant from a process creation in flight.
                wait_for_file(&marker.with_extension("pid"));
                fs::write(
                    marker.with_extension("spawned-pid"),
                    descendant.id().to_string(),
                )
                .expect("write descendant PID");
            }
            "short-grandchild" => {
                fs::write(marker.with_extension("pid"), std::process::id().to_string())
                    .expect("write descendant PID");
                thread::sleep(Duration::from_secs(2));
            }
            "breakaway-spawner" => {
                let mut command = fixture_command("grandchild", &marker);
                command.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
                match command.spawn() {
                    Ok(descendant) => {
                        fs::write(marker.with_extension("pid"), descendant.id().to_string())
                            .expect("write breakaway attempt PID");
                        thread::sleep(Duration::from_secs(60));
                    }
                    Err(_) => fs::write(marker.with_extension("breakaway"), b"blocked")
                        .expect("record rejected Job breakaway"),
                }
            }
            _ => panic!("unknown fixture mode"),
        }
    }

    fn start_spawner(directory: &TempDir) -> (ContainedChild, std::path::PathBuf) {
        let marker = directory.path().join("probe-started");
        let mut child = spawn_kill_on_drop_job(fixture_command("spawner", &marker))
            .expect("create suspended process and assign Job before execution");
        child.resume().expect("resume contained probe");
        (child, marker)
    }

    #[test]
    fn immediate_process_code_runs_only_after_contained_handle_is_returned_and_resumed() {
        let directory = TempDir::new();
        let marker = directory.path().join("started");
        let mut child = spawn_kill_on_drop_job(fixture_command("sentinel", &marker))
            .expect("create suspended process and assign Job");

        assert!(
            !marker.exists(),
            "process must not run before explicit resume"
        );
        assert!(child.take_stdin().is_err(), "stdin is gated until resume");
        assert!(child.take_stdout().is_err(), "stdout is gated until resume");
        assert!(child.take_stderr().is_err(), "stderr is gated until resume");
        assert!(child.try_wait().is_err(), "wait is gated until resume");
        child.resume().expect("resume contained process");
        assert!(child.resume().is_err(), "a contained process resumes once");
        assert!(child.take_stdin().unwrap().is_some());
        assert!(child.take_stderr().unwrap().is_some());
        let status = child.wait().expect("wait for contained process");
        assert!(status.success());
        assert_eq!(fs::read(marker).expect("read sentinel"), b"started");
    }

    #[test]
    fn kill_tree_closes_inherited_stdout_and_terminates_descendants() {
        let directory = TempDir::new();
        let (mut child, marker) = start_spawner(&directory);
        let stdout = child
            .take_stdout()
            .expect("resumed child output")
            .expect("piped stdout");
        let reader = thread::spawn(move || {
            let mut output = Vec::new();
            let mut stdout = stdout;
            stdout.read_to_end(&mut output).expect("read probe output");
            output
        });
        let descendant = descendant_pid(&marker);

        child
            .kill_tree()
            .expect("terminate all contained processes");
        let _ = child.wait().expect("reap direct child");
        let output = reader.join().expect("reader exits after Job termination");
        assert!(
            output
                .windows(b"contained probe started".len())
                .any(|window| window == b"contained probe started")
        );
        assert_windows_process_exits(descendant);
    }

    #[test]
    fn direct_child_exit_does_not_prove_job_tree_quiescence() {
        use std::time::Instant;

        let directory = TempDir::new();
        let marker = directory.path().join("exit-after-spawn");
        let mut child = spawn_kill_on_drop_job(fixture_command("exit-after-spawn", &marker))
            .expect("create suspended process and assign Job before execution");
        child.resume().expect("resume contained process");
        let descendant = descendant_pid(&marker);
        let started = Instant::now();
        assert!(
            child
                .wait()
                .expect("wait terminates and confirms the complete Job after its deadline")
                .success()
        );
        assert!(started.elapsed() >= Duration::from_millis(900));
        assert_windows_process_exits(descendant);
    }

    #[test]
    fn try_wait_keeps_direct_exit_unsettled_until_job_zero() {
        let directory = TempDir::new();
        let marker = directory.path().join("try-wait-parent-exits");
        let mut child = spawn_kill_on_drop_job(fixture_command("exit-after-spawn", &marker))
            .expect("create suspended process and assign Job before execution");
        let direct_child_pid = child.id();
        child.resume().expect("resume contained process");
        let descendant = descendant_pid(&marker);
        assert_windows_process_exits(direct_child_pid);

        assert_eq!(
            child.try_wait().expect("query direct exit and Job state"),
            None,
            "a reaped direct child with a live descendant is not a settled Job"
        );
        child.kill_tree().expect("terminate the remaining Job tree");
        assert!(
            child
                .try_wait()
                .expect("recheck Job after termination")
                .expect("Job zero returns the preserved direct exit status")
                .success()
        );
        assert_windows_process_exits(descendant);
    }

    #[test]
    fn wait_reports_normal_completion_after_job_is_empty() {
        let directory = TempDir::new();
        let mut child = spawn_kill_on_drop_job(fixture_command(
            "sentinel",
            &directory.path().join("normal-completion"),
        ))
        .expect("create suspended process and assign Job before execution");
        child.resume().expect("resume contained process");
        assert!(child.wait().expect("wait for empty Job").success());
        child
            .wait_for_job_quiescence(Duration::from_millis(1))
            .expect("returned status is settled only after Job reaches zero");
    }

    #[test]
    fn job_quiescence_wait_times_out_while_a_descendant_is_alive() {
        let directory = TempDir::new();
        let (mut child, marker) = start_spawner(&directory);
        let descendant = descendant_pid(&marker);
        let timeout = child
            .wait_for_job_quiescence(Duration::from_millis(80))
            .expect_err("a live descendant cannot be treated as quiescent");
        assert_eq!(timeout.kind(), std::io::ErrorKind::TimedOut);
        child.kill_tree().expect("terminate the Job process tree");
        let _ = child.wait().expect("reap direct child");
        child
            .wait_for_job_quiescence(Duration::from_secs(2))
            .expect("observe Job reaches zero active processes");
        assert_windows_process_exits(descendant);
    }

    #[test]
    fn job_quiescence_query_errors_fail_closed() {
        let mut calls = 0;
        let error = wait_until_job_empty(Duration::from_secs(1), Duration::from_millis(1), || {
            calls += 1;
            Err(std::io::Error::other("injected query failure"))
        })
        .expect_err("query failure cannot create a quiescence result");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert_eq!(
            calls, 1,
            "query errors must return without retrying as success"
        );
    }

    #[test]
    fn exit_status_is_not_reported_when_job_query_fails() {
        let directory = TempDir::new();
        let mut child = spawn_kill_on_drop_job(fixture_command(
            "sentinel",
            &directory.path().join("query-error"),
        ))
        .expect("create suspended process and assign Job before execution");
        child.resume().expect("resume contained process");
        let status = child.wait().expect("settle normal Job for query seam");
        let error = report_exit_only_after_job_empty(Some(status), || {
            Err(std::io::Error::other("injected Job query failure"))
        })
        .expect_err("query failure must prevent a settled result");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
    }

    #[test]
    fn dropping_contained_child_terminates_descendant_tree() {
        let directory = TempDir::new();
        let (child, marker) = start_spawner(&directory);
        let direct_child = child.id();
        let descendant = descendant_pid(&marker);

        drop(child);

        assert_windows_process_exits(direct_child);
        assert_windows_process_exits(descendant);
    }

    #[test]
    fn assigned_job_does_not_allow_descendants_to_break_away() {
        let directory = TempDir::new();
        let marker = directory.path().join("breakaway-probe");
        let mut child = spawn_kill_on_drop_job(fixture_command("breakaway-spawner", &marker))
            .expect("create suspended process and assign Job before execution");
        child.resume().expect("resume contained probe");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut attempted_child = None;
        while Instant::now() < deadline {
            let pid_file = marker.with_extension("pid");
            if pid_file.exists() {
                attempted_child = Some(
                    fs::read_to_string(pid_file)
                        .expect("read breakaway attempt PID")
                        .trim()
                        .parse::<u32>()
                        .expect("valid breakaway attempt PID"),
                );
                break;
            }
            if fs::read(marker.with_extension("breakaway"))
                .is_ok_and(|bytes| !bytes.is_empty())
            {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        child.kill_tree().expect("terminate assigned Job");
        let _ = child.wait().expect("reap direct child");
        if let Some(descendant) = attempted_child {
            assert_windows_process_exits(descendant);
        } else {
            assert_eq!(
                fs::read(marker.with_extension("breakaway"))
                    .expect("read denied breakaway evidence"),
                b"blocked",
                "descendant creation should fail when the Job denies breakaway"
            );
        }
    }

    #[test]
    fn containment_setup_failure_kills_the_suspended_process_before_returning_error() {
        let directory = TempDir::new();
        let marker = directory.path().join("must-not-run");

        assert!(
            spawn_kill_on_drop_job_fail_before_assignment(fixture_command("sentinel", &marker))
                .is_err()
        );
        thread::sleep(Duration::from_millis(50));
        assert!(
            !marker.exists(),
            "failed setup must not run uncontained code"
        );
    }

    #[test]
    fn job_resource_limits_attach_cleanly_to_spawned_child_process() {
        let directory = TempDir::new();
        let marker = directory.path().join("resource-limits-sentinel");
        let limits = super::JobResourceLimits {
            max_active_processes: Some(4),
            max_job_memory_bytes: Some(256 * 1024 * 1024),
            cpu_rate_percent: Some(50),
        };
        let mut child = super::spawn_kill_on_drop_job_with_limits(
            fixture_command("sentinel", &marker),
            limits,
        )
        .expect("spawn suspended process with hardened JobResourceLimits");

        // Re-applying updated resource limits while suspended also succeeds.
        super::apply_job_resource_limits(
            &child,
            super::JobResourceLimits {
                max_active_processes: Some(2),
                max_job_memory_bytes: Some(256 * 1024 * 1024),
                cpu_rate_percent: Some(75),
            },
        )
        .expect("apply updated JobResourceLimits to existing job");

        // Invalid limits fail closed before touching the OS.
        assert!(
            super::apply_job_resource_limits(
                &child,
                super::JobResourceLimits {
                    cpu_rate_percent: Some(0),
                    ..Default::default()
                },
            )
            .is_err()
        );
        assert!(
            super::apply_job_resource_limits(
                &child,
                super::JobResourceLimits {
                    cpu_rate_percent: Some(101),
                    ..Default::default()
                },
            )
            .is_err()
        );

        child.resume().expect("resume resource-limited child");
        let status = child.wait().expect("wait for resource-limited child");
        assert!(status.success());
        assert_eq!(fs::read(&marker).expect("read sentinel"), b"started");
    }
}

#[cfg(all(test, windows))]
mod workspace_root_directory_tests {
    use super::{
        file_has_protected_system_owner_dacl, open_directory_path_without_reparse,
        secure_current_user_file, win32::validate_relative_file_path,
    };
    use std::{
        fs, io,
        process::Command,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "litecowork-root-handle-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("create unique temporary directory");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn opens_local_directory_and_revalidates_full_volume_file_identity() {
        let temporary = TempDir::new();
        let selected = temporary.path().join("selected");
        let nested = selected.join("nested").join("leaf");
        fs::create_dir_all(&nested).expect("create nested selected folder");

        let opened = open_directory_path_without_reparse(&nested)
            .expect("open the selected folder without following reparse points");
        let identity = opened.identity();
        opened
            .revalidate_path(&nested)
            .expect("same path continues to identify the opened directory");
        assert!(
            open_directory_path_without_reparse(&nested)
                .expect("reopen selected folder")
                .identity()
                == identity
        );
    }

    #[test]
    fn path_replacement_with_another_directory_fails_identity_revalidation() {
        let temporary = TempDir::new();
        let selected = temporary.path().join("selected");
        let moved = temporary.path().join("moved-original");
        fs::create_dir(&selected).expect("create selected folder");
        let opened = open_directory_path_without_reparse(&selected).expect("open selected folder");

        fs::rename(&selected, &moved)
            .expect("move opened folder while handle allows delete sharing");
        fs::create_dir(&selected).expect("replace selected path with a different directory");

        assert!(opened.revalidate_path(&selected).is_err());
    }

    #[test]
    fn refuses_junctions_in_every_path_component() {
        let temporary = TempDir::new();
        let target = temporary.path().join("target");
        let junction = temporary.path().join("junction");
        fs::create_dir(&target).expect("create junction target");
        let result = Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .expect("run Windows junction creation command");
        assert!(result.status.success(), "junction setup failed");

        assert!(open_directory_path_without_reparse(&junction).is_err());
        assert!(open_directory_path_without_reparse(&junction.join("child")).is_err());
    }

    #[test]
    fn rejects_unc_and_wsl_locations() {
        for path in [
            std::path::Path::new(r"\\server\share\folder"),
            std::path::Path::new(r"\\wsl$\Ubuntu\home\user"),
            std::path::Path::new(r"\\wsl.localhost\Ubuntu\home\user"),
        ] {
            assert!(open_directory_path_without_reparse(path).is_err());
        }
    }

    #[test]
    fn creates_nested_relative_files_from_the_verified_directory_handle() {
        let temporary = TempDir::new();
        let root = temporary.path().join("safe-root");
        fs::create_dir(&root).expect("create root");
        let opened = open_directory_path_without_reparse(&root).expect("open safe root");

        opened
            .create_new_file(
                std::path::Path::new("nested/path/input.txt"),
                b"exact bytes",
            )
            .expect("create child path relative to the retained root handle");

        assert_eq!(
            fs::read(root.join("nested/path/input.txt")).expect("read created file"),
            b"exact bytes"
        );
    }

    #[test]
    fn relative_directory_creation_installs_a_protected_system_owner_dacl() {
        let temporary = TempDir::new();
        let root = temporary.path().join("safe-root");
        fs::create_dir(&root).expect("create root");
        let opened = open_directory_path_without_reparse(&root).expect("open safe root");

        let child = opened
            .create_new_directory(std::path::Path::new("private-child"))
            .expect("create protected child directory");

        assert!(child.has_protected_system_owner_dacl().unwrap());
    }

    #[test]
    fn current_user_state_file_dacl_is_verified_from_its_open_handle() {
        let temporary = TempDir::new();
        let path = temporary.path().join("runtime-state-probe");
        fs::write(&path, b"private state probe").expect("create state-file fixture");
        secure_current_user_file(&path).expect("apply Runtime private-file DACL");
        let file = fs::File::open(&path).expect("open protected state file");

        assert!(file_has_protected_system_owner_dacl(&file).unwrap());
    }

    #[test]
    fn relative_file_creation_rejects_a_junction_without_writing_outside_root() {
        let temporary = TempDir::new();
        let root = temporary.path().join("safe-root");
        let target = temporary.path().join("outside-target");
        let junction = root.join("escape");
        fs::create_dir(&root).expect("create root");
        fs::create_dir(&target).expect("create outside target");
        let opened = open_directory_path_without_reparse(&root).expect("open safe root");
        let result = Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .expect("run Windows junction creation command");
        assert!(result.status.success(), "junction setup failed");

        assert!(
            opened
                .create_new_file(
                    std::path::Path::new("escape/payload.txt"),
                    b"must not escape"
                )
                .is_err()
        );
        assert!(!target.join("payload.txt").exists());
    }

    #[test]
    fn relative_file_creation_rejects_absolute_and_parent_paths() {
        let temporary = TempDir::new();
        let root = temporary.path().join("safe-root");
        fs::create_dir(&root).expect("create root");
        let opened = open_directory_path_without_reparse(&root).expect("open safe root");

        for path in [
            std::path::Path::new("../outside.txt"),
            std::path::Path::new("C:\\outside.txt"),
            std::path::Path::new("nested/../../outside.txt"),
        ] {
            assert!(
                opened.create_new_file(path, b"no").is_err(),
                "accepted {path:?}"
            );
        }
    }

    #[test]
    fn relative_file_creation_is_create_new_and_never_overwrites() {
        let temporary = TempDir::new();
        let root = temporary.path().join("safe-root");
        fs::create_dir(&root).expect("create root");
        let opened = open_directory_path_without_reparse(&root).expect("open safe root");

        opened
            .create_new_file(std::path::Path::new("result.txt"), b"first")
            .expect("create new file");
        let error = opened
            .create_new_file(std::path::Path::new("result.txt"), b"replacement")
            .expect_err("existing file must not be overwritten");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(root.join("result.txt")).unwrap(), b"first");
    }

    #[test]
    fn relative_creation_stays_on_the_opened_directory_after_path_replacement() {
        let temporary = TempDir::new();
        let root = temporary.path().join("selected-root");
        let moved = temporary.path().join("moved-original");
        fs::create_dir(&root).expect("create root");
        let opened = open_directory_path_without_reparse(&root).expect("open root handle");

        fs::rename(&root, &moved).expect("rename opened directory");
        fs::create_dir(&root).expect("replace the visible path");
        opened
            .create_new_file(
                std::path::Path::new("pinned.txt"),
                b"stays under opened handle",
            )
            .expect("relative creation must remain anchored to the verified directory handle");

        assert_eq!(
            fs::read(moved.join("pinned.txt")).unwrap(),
            b"stays under opened handle"
        );
        assert!(!root.join("pinned.txt").exists());
        assert!(opened.revalidate_path(&root).is_err());
    }

    #[test]
    fn handle_relative_atomic_replacement_preserves_security_and_exact_content() {
        use std::{io::Write, os::windows::ffi::OsStrExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW,
        };

        let temporary = TempDir::new();
        let root_path = temporary.path().join("safe-root");
        fs::create_dir(&root_path).expect("create root");
        let target_path = root_path.join("answer.txt");
        fs::write(&target_path, b"before").expect("write base file");
        let mut target_wide: Vec<u16> = target_path.as_os_str().encode_wide().collect();
        target_wide.push(0);
        // SAFETY: target_wide is a NUL-terminated path to the test file.
        assert_ne!(
            unsafe {
                SetFileAttributesW(
                    target_wide.as_ptr(),
                    FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_HIDDEN,
                )
            },
            0,
            "mark test target hidden and archived"
        );
        let root = open_directory_path_without_reparse(&root_path).expect("open safe root");
        assert!(
            root.supports_durable_handle_relative_replace()
                .expect("query replacement filesystem")
        );

        let original = root
            .open_regular_file_beneath(std::path::Path::new("answer.txt"))
            .expect("open original relative to root handle");
        let expected_security = super::win32::test_security_summary(
            std::os::windows::io::AsRawHandle::as_raw_handle(&original),
        )
        .expect("read original owner, group, and DACL");
        let mut replacement = root
            .create_new_replacement_file_beneath(std::path::Path::new(".replacement.tmp"))
            .expect("create exclusive replacement temp relative to root handle");
        root.copy_replacement_metadata(&original, &replacement)
            .expect("copy owner, group, and DACL");
        assert_eq!(
            super::win32::test_security_summary(std::os::windows::io::AsRawHandle::as_raw_handle(
                &replacement
            ),)
            .expect("read replacement owner, group, and DACL"),
            expected_security
        );
        drop(original);
        replacement
            .write_all(b"approved replacement")
            .expect("write exact replacement content");
        replacement.sync_all().expect("flush staged content");

        root.replace_open_file_beneath(&replacement, std::path::Path::new("answer.txt"))
            .expect("atomically replace relative to verified parent handle");

        assert_eq!(
            fs::read(&target_path).expect("read replaced file"),
            b"approved replacement"
        );
        let final_metadata = fs::metadata(&target_path).expect("read replacement attributes");
        let final_attributes = std::os::windows::fs::MetadataExt::file_attributes(&final_metadata);
        assert_eq!(
            final_attributes & (FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_HIDDEN),
            FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_HIDDEN
        );
    }

    #[test]
    fn relative_file_path_has_a_bounded_total_utf16_length() {
        let component = "a".repeat(240);
        let too_long = std::iter::repeat_n(component.as_str(), 71)
            .collect::<Vec<_>>()
            .join("\\");
        assert!(validate_relative_file_path(std::path::Path::new(&too_long)).is_err());
    }

    #[test]
    fn handle_relative_scan_discovers_nested_regular_files_with_metadata() {
        let temporary = TempDir::new();
        let root = temporary.path().join("scan-root");
        fs::create_dir_all(root.join("alpha").join("beta")).expect("create nested directories");
        fs::write(root.join("top.txt"), b"top-bytes").expect("write top file");
        fs::write(root.join("alpha").join("mid.txt"), b"mid").expect("write mid file");
        fs::write(root.join("alpha").join("beta").join("deep.txt"), b"deep-content")
            .expect("write deep file");

        let opened = open_directory_path_without_reparse(&root).expect("open scan root");
        let mut scanned = opened
            .scan_regular_files_without_reparse(64)
            .expect("scan nested regular files without reparse");
        scanned.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

        let paths: Vec<&str> = scanned.iter().map(|entry| entry.relative_path.as_str()).collect();
        assert_eq!(paths, vec!["alpha/beta/deep.txt", "alpha/mid.txt", "top.txt"]);

        let deep = &scanned[0];
        assert_eq!(deep.file_name, "deep.txt");
        assert_eq!(deep.size_bytes, b"deep-content".len() as u64);
        assert_eq!(deep.volume_serial_number, opened.identity().volume_serial_number());
        assert_ne!(deep.file_id, [0u8; 16]);
        assert!(deep.modified_filetime > 0);
    }

    #[test]
    fn handle_relative_scan_skips_junctions_and_never_traverses_outside_root() {
        let temporary = TempDir::new();
        let root = temporary.path().join("scan-root");
        let outside = temporary.path().join("outside-secret");
        fs::create_dir_all(root.join("safe")).expect("create root and safe subdir");
        fs::create_dir(&outside).expect("create outside directory");
        fs::write(root.join("safe").join("inside.txt"), b"allowed").expect("write inside file");
        fs::write(outside.join("leaked.txt"), b"must-not-be-seen").expect("write outside file");

        let junction = root.join("escape-junction");
        let mklink = Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .expect("create Windows directory junction");
        assert!(mklink.status.success(), "mklink /J setup failed");

        let opened = open_directory_path_without_reparse(&root).expect("open scan root");
        let scanned = opened
            .scan_regular_files_without_reparse(64)
            .expect("scan root containing junction");

        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].relative_path, "safe/inside.txt");
        assert!(
            !scanned
                .iter()
                .any(|entry| entry.relative_path.contains("leaked.txt")
                    || entry.relative_path.contains("escape-junction"))
        );
    }
}

#[cfg(all(test, windows))]
mod windows_root_overlap_tests {
    use super::win32::test_canonical_volume_paths_overlap as overlaps;
    use super::windows_absolute_paths_overlap;
    use std::{fs, path::Path, process::Command};

    #[test]
    fn drive_letter_and_ancestor_comparison_is_ordinal_case_insensitive() {
        assert!(
            overlaps(
                r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Work\Project",
                r"\\?\Volume{11111111-1111-1111-1111-111111111111}\work\project\Child",
            )
            .expect("valid canonical volume paths")
        );
        assert!(
            overlaps(
                r"\\?\Volume{22222222-2222-2222-2222-222222222222}\Work\Project\Child",
                r"\\?\Volume{22222222-2222-2222-2222-222222222222}\work\project",
            )
            .expect("valid canonical volume paths")
        );
    }

    #[test]
    fn sibling_component_prefixes_do_not_overlap() {
        assert!(
            !overlaps(
                r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Work\Project",
                r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Work\Project-old",
            )
            .expect("valid canonical volume paths")
        );
    }

    #[test]
    fn unicode_case_pairs_use_windows_ordinal_comparison() {
        assert!(
            overlaps(
                "\\\\?\\Volume{11111111-1111-1111-1111-111111111111}\\Projects\\\u{00c4}gent",
                "\\\\?\\Volume{11111111-1111-1111-1111-111111111111}\\projects\\\u{00e4}GENT\\child",
            )
            .expect("valid canonical volume paths")
        );
    }

    #[test]
    fn different_drive_volumes_do_not_overlap() {
        assert!(
            !overlaps(
                r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Work\Project",
                r"\\?\Volume{22222222-2222-2222-2222-222222222222}\Work\Project\Child",
            )
            .expect("valid canonical volume paths")
        );
    }

    #[test]
    fn malformed_volume_guid_final_path_fails_closed() {
        assert!(overlaps(r"C:\Work", r"C:\Work").is_err());
        assert!(
            overlaps(
                r"\\?\Volume{missing-guid}\Work",
                r"\\?\Volume{missing-guid}\Work"
            )
            .is_err()
        );
    }

    #[test]
    fn subst_drive_aliases_resolve_to_the_same_volume_path_when_supported() {
        let nonce = format!("litecowork-subst-{}", std::process::id());
        let root = std::env::temp_dir().join(nonce);
        let parent = root.join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).expect("create temporary test tree");

        // SAFETY: GetLogicalDrives has no pointer arguments or retained state.
        let used_drive_mask =
            unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        let drive_letter = ('R'..='Z')
            .find(|letter| used_drive_mask & (1 << (u32::from(*letter) - u32::from('A'))) == 0);
        let Some(drive_letter) = drive_letter else {
            let _ = fs::remove_dir_all(&root);
            eprintln!("SUBST alias coverage unavailable: no free drive letter");
            return;
        };
        let drive = format!("{drive_letter}:");
        let mapping = Command::new("subst.exe")
            .arg(&drive)
            .arg(&parent)
            .status()
            .expect("run SUBST to create temporary alias");
        if !mapping.success() {
            let _ = fs::remove_dir_all(&root);
            eprintln!("SUBST alias coverage unavailable: host rejected temporary mapping");
            return;
        }
        struct SubstCleanup(String);
        impl Drop for SubstCleanup {
            fn drop(&mut self) {
                let _ = Command::new("subst.exe")
                    .args([self.0.as_str(), "/D"])
                    .status();
            }
        }
        let _cleanup = SubstCleanup(drive.clone());
        let aliased_child = format!("{drive}\\child");
        assert!(
            windows_absolute_paths_overlap(&parent, Path::new(&aliased_child))
                .expect("resolve both directory handles to volume GUID paths")
        );
        drop(_cleanup);
        fs::remove_dir_all(&root).expect("remove temporary test tree");
    }
}
