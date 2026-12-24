//! Phase C3 Windows NTFS Junction-Safe Worktrees & Hidden-Ref Checkpoints:
//! 1. Always sets `GIT_OPTIONAL_LOCKS=0` and `GIT_TERMINAL_PROMPT=0` on daemon git commands
//!    so background inspection/checkpointing never contends on `.git/index.lock` or hangs.
//! 2. NTFS junction / symlink-safe worktree path validation & removal planning so worktree
//!    cleanup never follows reparse points into the primary repository or user directories.
//! 3. Hidden-ref checkpoints under `refs/litecowork/checkpoints/<workspace>/<turn>` that
//!    never pollute `refs/heads/` or `refs/tags/`.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub(crate) const HIDDEN_CHECKPOINT_REF_PREFIX: &str = "refs/litecowork/checkpoints/";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GitCommandSpec {
    pub repo_root: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl GitCommandSpec {
    /// Construct a lock-free, non-interactive Git command specification.
    pub(crate) fn lock_free(repo_root: impl Into<PathBuf>, args: Vec<String>) -> Self {
        Self {
            repo_root: repo_root.into(),
            args,
            env: vec![
                ("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned()),
                ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
            ],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WorktreeSafetyError {
    NotAbsolute,
    EscapesWorktreeRoot,
    ContainsTraversalSegment,
    ReparsePointOrSymlinkDetected { path: PathBuf },
    InvalidRefSegment { segment: String },
}

/// Returns true if `path` is a symlink or (on Windows) an NTFS reparse point / junction.
pub(crate) fn is_reparse_point_or_symlink(path: &Path) -> std::io::Result<bool> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Validates that `candidate` is strictly contained within `worktrees_root`, contains no
/// `..` traversal components, and has no symlink/NTFS-junction reparse point on the path.
pub(crate) fn validate_worktree_path(
    worktrees_root: &Path,
    candidate: &Path,
) -> Result<PathBuf, WorktreeSafetyError> {
    if !worktrees_root.is_absolute() || !candidate.is_absolute() {
        return Err(WorktreeSafetyError::NotAbsolute);
    }
    for component in candidate.components() {
        if matches!(component, Component::ParentDir) {
            return Err(WorktreeSafetyError::ContainsTraversalSegment);
        }
    }
    if !candidate.starts_with(worktrees_root) || candidate == worktrees_root {
        return Err(WorktreeSafetyError::EscapesWorktreeRoot);
    }

    // Walk every existing ancestor from worktrees_root down to candidate to ensure no junction/symlink.
    let rel = candidate
        .strip_prefix(worktrees_root)
        .map_err(|_| WorktreeSafetyError::EscapesWorktreeRoot)?;
    let mut current = worktrees_root.to_path_buf();
    for component in rel.components() {
        current.push(component);
        if current.exists() {
            let is_reparse = is_reparse_point_or_symlink(&current).unwrap_or(true);
            if is_reparse {
                return Err(WorktreeSafetyError::ReparsePointOrSymlinkDetected { path: current });
            }
        }
    }
    Ok(candidate.to_path_buf())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SafeRemovalAction {
    RemoveJunctionLinkOnly(PathBuf),
    RemoveDirectoryTree(PathBuf),
}

/// Plans a junction-safe removal action for a worktree path. If the leaf itself is an NTFS
/// junction or symlink, only the link entry is removed (never recursing into its target).
pub(crate) fn plan_safe_worktree_removal(
    worktrees_root: &Path,
    worktree_dir: &Path,
) -> Result<SafeRemovalAction, WorktreeSafetyError> {
    if !worktrees_root.is_absolute() || !worktree_dir.is_absolute() {
        return Err(WorktreeSafetyError::NotAbsolute);
    }
    for component in worktree_dir.components() {
        if matches!(component, Component::ParentDir) {
            return Err(WorktreeSafetyError::ContainsTraversalSegment);
        }
    }
    if !worktree_dir.starts_with(worktrees_root) || worktree_dir == worktrees_root {
        return Err(WorktreeSafetyError::EscapesWorktreeRoot);
    }
    if worktree_dir.exists() && is_reparse_point_or_symlink(worktree_dir).unwrap_or(true) {
        return Ok(SafeRemovalAction::RemoveJunctionLinkOnly(
            worktree_dir.to_path_buf(),
        ));
    }
    Ok(SafeRemovalAction::RemoveDirectoryTree(
        worktree_dir.to_path_buf(),
    ))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct HiddenRefCheckpoint {
    pub workspace_id: String,
    pub turn_id: String,
    pub full_ref_name: String,
    pub commit_oid: String,
}

fn validate_ref_segment(segment: &str) -> Result<(), WorktreeSafetyError> {
    if segment.is_empty()
        || segment.len() > 128
        || segment.starts_with('.')
        || segment.ends_with('.')
        || segment.contains("..")
        || segment.contains('/')
        || segment.contains('\\')
        || !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(WorktreeSafetyError::InvalidRefSegment {
            segment: segment.to_owned(),
        });
    }
    Ok(())
}

/// Build a canonical hidden-ref name (`refs/litecowork/checkpoints/<workspace_id>/<turn_id>`)
/// and corresponding lock-free `git update-ref` command.
pub(crate) fn build_hidden_ref_checkpoint(
    repo_root: &Path,
    workspace_id: &str,
    turn_id: &str,
    commit_oid: &str,
) -> Result<(HiddenRefCheckpoint, GitCommandSpec), WorktreeSafetyError> {
    validate_ref_segment(workspace_id)?;
    validate_ref_segment(turn_id)?;
    let valid_oid = (commit_oid.len() == 40 || commit_oid.len() == 64)
        && commit_oid.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid_oid {
        return Err(WorktreeSafetyError::InvalidRefSegment {
            segment: commit_oid.to_owned(),
        });
    }
    let full_ref_name = format!("{HIDDEN_CHECKPOINT_REF_PREFIX}{workspace_id}/{turn_id}");
    let checkpoint = HiddenRefCheckpoint {
        workspace_id: workspace_id.to_owned(),
        turn_id: turn_id.to_owned(),
        full_ref_name: full_ref_name.clone(),
        commit_oid: commit_oid.to_ascii_lowercase(),
    };
    let cmd = GitCommandSpec::lock_free(
        repo_root,
        vec![
            "update-ref".to_owned(),
            full_ref_name,
            checkpoint.commit_oid.clone(),
        ],
    );
    Ok((checkpoint, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_command_spec_always_sets_optional_locks_zero() {
        let spec = GitCommandSpec::lock_free(
            PathBuf::from("/repo"),
            vec!["status".to_owned(), "--porcelain".to_owned()],
        );
        assert!(spec
            .env
            .iter()
            .any(|(k, v)| k == "GIT_OPTIONAL_LOCKS" && v == "0"));
        assert!(spec
            .env
            .iter()
            .any(|(k, v)| k == "GIT_TERMINAL_PROMPT" && v == "0"));
    }

    #[test]
    fn validate_worktree_path_blocks_traversal_and_escape() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ok_child = root.join("wt-1");
        std::fs::create_dir_all(&ok_child).unwrap();
        assert_eq!(validate_worktree_path(root, &ok_child), Ok(ok_child.clone()));

        assert_eq!(
            validate_worktree_path(root, root),
            Err(WorktreeSafetyError::EscapesWorktreeRoot)
        );
        let traversal = root.join("wt-1").join("..").join("outside");
        assert_eq!(
            validate_worktree_path(root, &traversal),
            Err(WorktreeSafetyError::ContainsTraversalSegment)
        );
    }

    #[test]
    fn hidden_ref_checkpoint_uses_isolated_namespace_and_rejects_bad_refs() {
        let oid = "0123456789abcdef0123456789abcdef01234567";
        let (cp, cmd) =
            build_hidden_ref_checkpoint(Path::new("/repo"), "ws_alpha", "turn-42", oid).unwrap();
        assert_eq!(cp.full_ref_name, "refs/litecowork/checkpoints/ws_alpha/turn-42");
        assert!(!cp.full_ref_name.starts_with("refs/heads/"));
        assert!(!cp.full_ref_name.starts_with("refs/tags/"));
        assert_eq!(cmd.args[0], "update-ref");
        assert!(cmd
            .env
            .iter()
            .any(|(k, v)| k == "GIT_OPTIONAL_LOCKS" && v == "0"));

        assert!(build_hidden_ref_checkpoint(Path::new("/repo"), "../escape", "t1", oid).is_err());
        assert!(build_hidden_ref_checkpoint(Path::new("/repo"), "ws1", "t1", "not-a-sha").is_err());
    }
}
