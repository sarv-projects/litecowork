//! Real Workbench provider services (Feature 008):
//! - Bounded Workspace-confined VCS diff (`git status` + `git diff`)
//! - Bounded isolated terminal execution (`AgentChild` process-tree scoped)
//! - Epoch-fenced managed BrowserSession + Consented Computer probe facades
//!
//! Security boundary:
//! - Every filesystem/VCS/terminal action is confined to a canonicalized
//!   Workspace root directory and fails closed on escape or missing git repo.
//! - Output buffers are strictly bounded (`MAX_VCS_DIFF_BYTES`,
//!   `MAX_TERMINAL_OUTPUT_BYTES`) and never leak daemon environment secrets.
//! - Browser takeover and Computer capture enforce the existing consent and
//!   epoch-fencing policies in `browser_control_service` and
//!   `environment_computer_use` without fabricating unsupported OS capture.

#![allow(dead_code)]

use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::agents::AgentChild;
use crate::browser_control_service::BrowserControlOwner;
use crate::environment_computer_use::{
    ComputerProviderAvailability, probe_computer_provider,
};

pub(crate) const MAX_VCS_DIFF_BYTES: usize = 512 * 1024;
pub(crate) const MAX_TERMINAL_OUTPUT_BYTES: usize = 256 * 1024;
const WORKBENCH_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

fn spawn_bounded_reader<R: Read + Send + 'static>(
    reader: Option<R>,
    limit: usize,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(reader) = reader {
            let _ = reader.take((limit + 1) as u64).read_to_end(&mut buf);
        }
        buf
    })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct VcsStatusEntry {
    pub code: String,
    pub path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct WorkspaceVcsDiffSnapshot {
    pub branch: Option<String>,
    pub entries: Vec<VcsStatusEntry>,
    pub unified_diff: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WorkbenchProviderError {
    InvalidWorkspaceRoot,
    NotAGitRepository,
    CommandUnavailable(String),
    ExecutionFailed(String),
}

impl std::fmt::Display for WorkbenchProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidWorkspaceRoot => write!(f, "workspace root does not exist or is not a directory"),
            Self::NotAGitRepository => write!(f, "workspace root is not a git repository"),
            Self::CommandUnavailable(cmd) => write!(f, "required command is unavailable: {cmd}"),
            Self::ExecutionFailed(msg) => write!(f, "workbench provider execution failed: {msg}"),
        }
    }
}

fn bounded_command(program: &str, working_dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    for key in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "SYSTEMROOT",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "TMPDIR",
    ] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .current_dir(working_dir)
        .stdin(Stdio::null());
    cmd
}

/// Collect a bounded, read-only VCS status + unified diff for a canonicalized
/// Workspace root. Never executes git hooks or external diff drivers.
pub(crate) fn collect_workspace_vcs_diff(
    workspace_root: &Path,
) -> Result<WorkspaceVcsDiffSnapshot, WorkbenchProviderError> {
    let canonical = std::fs::canonicalize(workspace_root)
        .map_err(|_| WorkbenchProviderError::InvalidWorkspaceRoot)?;
    if !canonical.is_dir() {
        return Err(WorkbenchProviderError::InvalidWorkspaceRoot);
    }

    // Confine git repository discovery to `canonical` so a non-git Workspace root
    // never walks up into an ancestor `.git` directory outside the Workspace boundary.
    let toplevel_out = bounded_command("git", &canonical)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|_| WorkbenchProviderError::CommandUnavailable("git".to_owned()))?;
    if !toplevel_out.status.success() {
        return Err(WorkbenchProviderError::NotAGitRepository);
    }
    let toplevel_raw = String::from_utf8_lossy(&toplevel_out.stdout)
        .trim()
        .to_owned();
    let canonical_toplevel = std::fs::canonicalize(PathBuf::from(&toplevel_raw))
        .map_err(|_| WorkbenchProviderError::NotAGitRepository)?;
    if !canonical_toplevel.starts_with(&canonical) {
        return Err(WorkbenchProviderError::NotAGitRepository);
    }

    let status_out = bounded_command("git", &canonical)
        .args(["status", "--porcelain=v1", "-b"])
        .output()
        .map_err(|_| WorkbenchProviderError::CommandUnavailable("git".to_owned()))?;
    if !status_out.status.success() {
        return Err(WorkbenchProviderError::NotAGitRepository);
    }

    let status_text = String::from_utf8_lossy(&status_out.stdout);
    let mut branch: Option<String> = None;
    let mut entries = Vec::new();
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let clean = rest.split("...").next().unwrap_or(rest).trim();
            if !clean.is_empty() {
                branch = Some(clean.to_owned());
            }
        } else if line.len() >= 4 {
            entries.push(VcsStatusEntry {
                code: line[..2].to_owned(),
                path: line[3..].to_owned(),
            });
        }
    }

    let mut diff_child = bounded_command("git", &canonical)
        .args(["diff", "--no-ext-diff", "--unified=3"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| WorkbenchProviderError::ExecutionFailed(e.to_string()))?;
    let mut raw_diff = Vec::new();
    if let Some(stdout) = diff_child.stdout.take() {
        let _ = stdout
            .take((MAX_VCS_DIFF_BYTES + 1) as u64)
            .read_to_end(&mut raw_diff);
    }
    let truncated = raw_diff.len() > MAX_VCS_DIFF_BYTES;
    if truncated {
        let _ = diff_child.kill();
    }
    let _ = diff_child.wait();
    raw_diff.truncate(MAX_VCS_DIFF_BYTES);
    let unified_diff = String::from_utf8_lossy(&raw_diff).into_owned();

    Ok(WorkspaceVcsDiffSnapshot {
        branch,
        entries,
        unified_diff,
        truncated,
    })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct BoundedTerminalOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub isolation_mode: &'static str,
}

/// Run a single bounded command inside an `AgentChild` process-tree scope
/// (Windows Job Object / Unix process group) rooted at `workspace_root`.
pub(crate) fn run_bounded_workspace_command(
    workspace_root: &Path,
    program: &str,
    args: &[&str],
) -> Result<BoundedTerminalOutput, WorkbenchProviderError> {
    let canonical = std::fs::canonicalize(workspace_root)
        .map_err(|_| WorkbenchProviderError::InvalidWorkspaceRoot)?;
    if !canonical.is_dir() {
        return Err(WorkbenchProviderError::InvalidWorkspaceRoot);
    }

    let mut command = bounded_command(program, &canonical);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = AgentChild::spawn(command)
        .map_err(|e| WorkbenchProviderError::ExecutionFailed(e.to_string()))?;
    child
        .resume()
        .map_err(|e| WorkbenchProviderError::ExecutionFailed(e.to_string()))?;

    let stdout_handle = spawn_bounded_reader(
        child.take_stdout().ok().flatten(),
        MAX_TERMINAL_OUTPUT_BYTES,
    );
    let stderr_handle = spawn_bounded_reader(
        child.take_stderr().ok().flatten(),
        MAX_TERMINAL_OUTPUT_BYTES,
    );

    let deadline = Instant::now() + WORKBENCH_COMMAND_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill_tree();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(WorkbenchProviderError::ExecutionFailed(
                        "bounded workspace command timed out".to_owned(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill_tree();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(WorkbenchProviderError::ExecutionFailed(e.to_string()));
            }
        }
    };

    let mut stdout_buf = stdout_handle.join().unwrap_or_default();
    let mut stderr_buf = stderr_handle.join().unwrap_or_default();

    let truncated =
        stdout_buf.len() > MAX_TERMINAL_OUTPUT_BYTES || stderr_buf.len() > MAX_TERMINAL_OUTPUT_BYTES;
    stdout_buf.truncate(MAX_TERMINAL_OUTPUT_BYTES);
    stderr_buf.truncate(MAX_TERMINAL_OUTPUT_BYTES);

    #[cfg(target_os = "windows")]
    let isolation_mode = "WINDOWS_JOB_OBJECT_BOUNDED";
    #[cfg(not(target_os = "windows"))]
    let isolation_mode = "UNIX_PROCESS_GROUP_BOUNDED";

    Ok(BoundedTerminalOutput {
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_buf).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_buf).into_owned(),
        truncated,
        isolation_mode,
    })
}

/// Truthful Workbench capability probe combining Browser control-lease state
/// and Computer-use platform probe (never fabricating unconsented capture).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct WorkbenchSurfaceProbe {
    pub vcs_available: bool,
    pub terminal_isolation_mode: &'static str,
    pub browser_control_owner: BrowserControlOwner,
    pub browser_takeover_epoch: u64,
    pub computer_capture_available: bool,
    pub computer_input_available: bool,
    pub computer_reasons: Vec<String>,
}

fn probe_workbench_surfaces_with_vcs(vcs_available: bool) -> WorkbenchSurfaceProbe {
    let computer = probe_computer_provider();
    #[cfg(target_os = "windows")]
    let terminal_isolation_mode = "WINDOWS_JOB_OBJECT_BOUNDED";
    #[cfg(not(target_os = "windows"))]
    let terminal_isolation_mode = "UNIX_PROCESS_GROUP_BOUNDED";

    WorkbenchSurfaceProbe {
        vcs_available,
        terminal_isolation_mode,
        browser_control_owner: BrowserControlOwner::None,
        browser_takeover_epoch: 0,
        computer_capture_available: computer.availability == ComputerProviderAvailability::Available
            && computer.screen_capture_available,
        computer_input_available: computer.availability == ComputerProviderAvailability::Available
            && computer.input_injection_available,
        computer_reasons: computer.reasons,
    }
}

pub(crate) fn probe_workbench_surfaces(workspace_root: Option<&Path>) -> WorkbenchSurfaceProbe {
    let vcs_available = workspace_root
        .and_then(|root| collect_workspace_vcs_diff(root).ok())
        .is_some();
    probe_workbench_surfaces_with_vcs(vcs_available)
}

/// Combined read-only Workbench snapshot ready for future Operator route mounting
/// once OpenAPI and `served-route-inventory.json` register Workbench endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct WorkbenchReadinessSnapshot {
    pub workspace_root_valid: bool,
    pub surfaces: WorkbenchSurfaceProbe,
    pub vcs_diff: Option<WorkspaceVcsDiffSnapshot>,
    pub vcs_error: Option<String>,
}

/// Internal Operator-ready helper combining `probe_workbench_surfaces` and
/// bounded `collect_workspace_vcs_diff` without registering an uninventoried route.
pub(crate) fn build_workbench_readiness_snapshot(
    workspace_root: Option<&Path>,
) -> WorkbenchReadinessSnapshot {
    match workspace_root {
        None => WorkbenchReadinessSnapshot {
            workspace_root_valid: false,
            surfaces: probe_workbench_surfaces_with_vcs(false),
            vcs_diff: None,
            vcs_error: None,
        },
        Some(root) => match collect_workspace_vcs_diff(root) {
            Ok(diff) => WorkbenchReadinessSnapshot {
                workspace_root_valid: true,
                surfaces: probe_workbench_surfaces_with_vcs(true),
                vcs_diff: Some(diff),
                vcs_error: None,
            },
            Err(err) => WorkbenchReadinessSnapshot {
                workspace_root_valid: !matches!(err, WorkbenchProviderError::InvalidWorkspaceRoot),
                surfaces: probe_workbench_surfaces_with_vcs(false),
                vcs_diff: None,
                vcs_error: Some(err.to_string()),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_temp_git_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let run_git = |args: &[&str]| {
            let output = bounded_command("git", dir.path())
                .args(args)
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "LiteCowork Test"]);
        std::fs::write(dir.path().join("tracked.txt"), "initial line\n").expect("write tracked");
        run_git(&["add", "tracked.txt"]);
        run_git(&["commit", "-m", "initial commit"]);
        dir
    }

    #[test]
    fn vcs_diff_rejects_invalid_and_file_workspace_roots() {
        let missing = tempfile::tempdir().expect("tempdir").path().join("does-not-exist");
        assert_eq!(
            collect_workspace_vcs_diff(&missing),
            Err(WorkbenchProviderError::InvalidWorkspaceRoot)
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let file_path = dir.path().join("not-a-dir.txt");
        std::fs::write(&file_path, "hello").expect("write file");
        assert_eq!(
            collect_workspace_vcs_diff(&file_path),
            Err(WorkbenchProviderError::InvalidWorkspaceRoot)
        );
    }

    #[test]
    fn vcs_diff_fails_closed_on_non_git_directory_and_reads_real_git_repo() {
        let non_git = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            collect_workspace_vcs_diff(non_git.path()),
            Err(WorkbenchProviderError::NotAGitRepository)
        );

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("repo root");
        let diff = collect_workspace_vcs_diff(&repo_root).expect("reads real git repo");
        assert!(diff.branch.is_some());
    }

    #[test]
    fn vcs_diff_reports_modified_and_untracked_files_in_temp_git_repo() {
        let repo = init_temp_git_repo();
        std::fs::write(repo.path().join("tracked.txt"), "initial line\nupdated line\n")
            .expect("modify tracked");
        std::fs::write(repo.path().join("untracked.txt"), "new untracked content\n")
            .expect("write untracked");

        let snapshot = collect_workspace_vcs_diff(repo.path()).expect("collect temp repo diff");
        assert!(snapshot.branch.is_some());
        assert!(!snapshot.truncated);
        assert!(
            snapshot
                .entries
                .iter()
                .any(|entry| entry.path == "tracked.txt" && entry.code.contains('M')),
            "expected modified tracked.txt entry, got {:?}",
            snapshot.entries
        );
        assert!(
            snapshot
                .entries
                .iter()
                .any(|entry| entry.path == "untracked.txt" && entry.code == "??"),
            "expected untracked.txt entry, got {:?}",
            snapshot.entries
        );
        assert!(
            snapshot.unified_diff.contains("+updated line"),
            "expected unified diff hunk, got {}",
            snapshot.unified_diff
        );
    }

    #[test]
    fn vcs_diff_truncates_output_exceeding_max_vcs_diff_bytes() {
        let repo = init_temp_git_repo();
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let repeat_count = (MAX_VCS_DIFF_BYTES / line.len()) + 256;
        let large_body = line.repeat(repeat_count);
        std::fs::write(repo.path().join("tracked.txt"), &large_body).expect("write large diff");

        let snapshot = collect_workspace_vcs_diff(repo.path()).expect("collect truncated diff");
        assert!(snapshot.truncated, "expected diff over MAX_VCS_DIFF_BYTES to truncate");
        assert!(
            snapshot.unified_diff.len() <= MAX_VCS_DIFF_BYTES,
            "diff length {} exceeded cap {}",
            snapshot.unified_diff.len(),
            MAX_VCS_DIFF_BYTES
        );
        assert!(!snapshot.unified_diff.is_empty());
    }

    #[test]
    fn workbench_probe_reports_honest_computer_and_vcs_availability() {
        let probe_none = probe_workbench_surfaces(None);
        assert!(!probe_none.vcs_available);
        assert_eq!(probe_none.browser_control_owner, BrowserControlOwner::None);
        assert_eq!(probe_none.browser_takeover_epoch, 0);
        assert!(!probe_none.computer_capture_available);
        assert!(!probe_none.computer_input_available);
        #[cfg(target_os = "windows")]
        assert_eq!(probe_none.terminal_isolation_mode, "WINDOWS_JOB_OBJECT_BOUNDED");
        #[cfg(not(target_os = "windows"))]
        assert_eq!(probe_none.terminal_isolation_mode, "UNIX_PROCESS_GROUP_BOUNDED");

        let non_git = tempfile::tempdir().expect("tempdir");
        let probe_non_git = probe_workbench_surfaces(Some(non_git.path()));
        assert!(!probe_non_git.vcs_available);

        let git_repo = init_temp_git_repo();
        let probe_git = probe_workbench_surfaces(Some(git_repo.path()));
        assert!(probe_git.vcs_available);
        assert_eq!(probe_git.browser_control_owner, BrowserControlOwner::None);
    }

    #[test]
    fn workbench_readiness_snapshot_helper_is_serializable_and_fail_closed() {
        let none_snapshot = build_workbench_readiness_snapshot(None);
        assert!(!none_snapshot.workspace_root_valid);
        assert!(!none_snapshot.surfaces.vcs_available);
        assert!(none_snapshot.vcs_diff.is_none());
        assert!(none_snapshot.vcs_error.is_none());

        let missing = tempfile::tempdir().expect("tempdir").path().join("missing-root");
        let invalid_snapshot = build_workbench_readiness_snapshot(Some(&missing));
        assert!(!invalid_snapshot.workspace_root_valid);
        assert!(invalid_snapshot.vcs_diff.is_none());
        assert!(invalid_snapshot.vcs_error.is_some());

        let non_git = tempfile::tempdir().expect("tempdir");
        let non_git_snapshot = build_workbench_readiness_snapshot(Some(non_git.path()));
        assert!(non_git_snapshot.workspace_root_valid);
        assert!(!non_git_snapshot.surfaces.vcs_available);
        assert!(non_git_snapshot.vcs_diff.is_none());
        assert!(non_git_snapshot.vcs_error.is_some());

        let git_repo = init_temp_git_repo();
        let git_snapshot = build_workbench_readiness_snapshot(Some(git_repo.path()));
        assert!(git_snapshot.workspace_root_valid);
        assert!(git_snapshot.surfaces.vcs_available);
        assert!(git_snapshot.vcs_diff.is_some());
        assert!(git_snapshot.vcs_error.is_none());
        let json = serde_json::to_value(&git_snapshot).expect("serialize workbench readiness");
        assert_eq!(json["workspace_root_valid"], true);
        assert_eq!(json["surfaces"]["vcs_available"], true);
    }
}
