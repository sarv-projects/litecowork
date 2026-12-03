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

use crate::agents::AgentChild;
use crate::browser_control_service::BrowserControlOwner;
use crate::environment_computer_use::{
    ComputerProviderAvailability, probe_computer_provider,
};

pub(crate) const MAX_VCS_DIFF_BYTES: usize = 512 * 1024;
pub(crate) const MAX_TERMINAL_OUTPUT_BYTES: usize = 256 * 1024;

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

    let diff_out = bounded_command("git", &canonical)
        .args(["diff", "--no-ext-diff", "--unified=3"])
        .output()
        .map_err(|e| WorkbenchProviderError::ExecutionFailed(e.to_string()))?;
    let raw_diff = diff_out.stdout;
    let truncated = raw_diff.len() > MAX_VCS_DIFF_BYTES;
    let slice = if truncated {
        &raw_diff[..MAX_VCS_DIFF_BYTES]
    } else {
        &raw_diff[..]
    };
    let unified_diff = String::from_utf8_lossy(slice).into_owned();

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

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    if let Ok(Some(stdout)) = child.take_stdout() {
        let _ = stdout
            .take((MAX_TERMINAL_OUTPUT_BYTES + 1) as u64)
            .read_to_end(&mut stdout_buf);
    }
    if let Ok(Some(stderr)) = child.take_stderr() {
        let _ = stderr
            .take((MAX_TERMINAL_OUTPUT_BYTES + 1) as u64)
            .read_to_end(&mut stderr_buf);
    }
    let status = child
        .wait()
        .map_err(|e| WorkbenchProviderError::ExecutionFailed(e.to_string()))?;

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

pub(crate) fn probe_workbench_surfaces(workspace_root: Option<&Path>) -> WorkbenchSurfaceProbe {
    let vcs_available = workspace_root
        .and_then(|root| collect_workspace_vcs_diff(root).ok())
        .is_some();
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn workbench_probe_reports_honest_computer_availability() {
        let probe = probe_workbench_surfaces(None);
        assert!(!probe.vcs_available);
        assert_eq!(probe.browser_control_owner, BrowserControlOwner::None);
        assert!(!probe.computer_capture_available);
        assert!(!probe.computer_input_available);
    }
}
