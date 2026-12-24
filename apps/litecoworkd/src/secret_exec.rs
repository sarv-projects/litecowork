//! Wave 5 Quick Wins:
//! 1. `NG-P4-09` `secret_exec`: injects secrets via private temp files (`0600` on Unix,
//!    zeroized and unlinked on Drop) while stripping dangerous loader/shell env vars.
//! 2. `NG-P3-F19` `DualLoopGuard`: catches both consecutive identical tool invocations
//!    and sliding-window oscillation / no-progress loops.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use zeroize::Zeroize;

/// Environment variables stripped from child processes launched via `secret_exec`
/// to prevent dynamic-linker or shell-startup injection.
pub(crate) const BLOCKED_CHILD_ENV_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "NODE_OPTIONS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "BASH_ENV",
    "ENV",
    "ZDOTDIR",
    "PROMPT_COMMAND",
];

/// Filter an environment map for a child process, removing blocked injection variables.
pub(crate) fn sanitize_child_env(raw_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    raw_env
        .iter()
        .filter(|(k, _)| {
            let upper = k.to_ascii_uppercase();
            !BLOCKED_CHILD_ENV_KEYS.iter().any(|blocked| *blocked == upper)
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// RAII temp-file secret holder that creates a private file (`0600` on Unix),
/// overwrites its bytes with zeroes, and removes it on Drop.
#[derive(Debug)]
pub(crate) struct SecretTempFileGuard {
    path: PathBuf,
    byte_len: usize,
}

impl SecretTempFileGuard {
    pub(crate) fn create_in(
        dir: &Path,
        file_name: &str,
        secret_bytes: &[u8],
    ) -> std::io::Result<Self> {
        if file_name.is_empty()
            || file_name.contains('/')
            || file_name.contains('\\')
            || file_name.contains("..")
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid secret temp file name",
            ));
        }
        std::fs::create_dir_all(dir)?;
        let path = dir.join(file_name);

        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(secret_bytes)?;
            f.sync_all()?;
        }
        #[cfg(not(unix))]
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            f.write_all(secret_bytes)?;
            f.sync_all()?;
        }

        Ok(Self {
            path,
            byte_len: secret_bytes.len(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SecretTempFileGuard {
    fn drop(&mut self) {
        if self.path.exists() {
            let mut zeros = vec![0u8; self.byte_len.max(1)];
            let _ = std::fs::write(&self.path, &zeros);
            zeros.zeroize();
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LoopGuardVerdict {
    Allow,
    Trip { reason: &'static str, signature: String },
}

/// `NG-P3-F19` Dual Loop Guard: trips if the same tool signature repeats consecutively
/// (`max_consecutive`, default 3) OR exceeds `max_in_window` (default 6) occurrences within
/// the last `window_size` (default 12) calls (catching A -> B -> A -> B oscillations).
#[derive(Clone, Debug)]
pub(crate) struct DualLoopGuard {
    max_consecutive: usize,
    max_in_window: usize,
    window_size: usize,
    recent: VecDeque<String>,
}

impl Default for DualLoopGuard {
    fn default() -> Self {
        Self::new(3, 6, 12)
    }
}

impl DualLoopGuard {
    pub(crate) fn new(max_consecutive: usize, max_in_window: usize, window_size: usize) -> Self {
        Self {
            max_consecutive: max_consecutive.max(2),
            max_in_window: max_in_window.max(2),
            window_size: window_size.max(4),
            recent: VecDeque::new(),
        }
    }

    pub(crate) fn record_and_check(&mut self, signature: &str) -> LoopGuardVerdict {
        if self.recent.len() == self.window_size {
            self.recent.pop_front();
        }
        self.recent.push_back(signature.to_owned());

        let consecutive = self
            .recent
            .iter()
            .rev()
            .take_while(|entry| entry.as_str() == signature)
            .count();
        if consecutive >= self.max_consecutive {
            return LoopGuardVerdict::Trip {
                reason: "consecutive_identical_tool_calls",
                signature: signature.to_owned(),
            };
        }

        let in_window = self
            .recent
            .iter()
            .filter(|entry| entry.as_str() == signature)
            .count();
        if in_window >= self.max_in_window {
            return LoopGuardVerdict::Trip {
                reason: "sliding_window_loop_oscillation",
                signature: signature.to_owned(),
            };
        }

        LoopGuardVerdict::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_child_env_strips_loader_and_shell_injection_vars() {
        let mut env = BTreeMap::new();
        env.insert("LD_PRELOAD".to_owned(), "/tmp/evil.so".to_owned());
        env.insert("NODE_OPTIONS".to_owned(), "--require /tmp/evil.js".to_owned());
        env.insert("RUST_LOG".to_owned(), "info".to_owned());
        let clean = sanitize_child_env(&env);
        assert!(!clean.contains_key("LD_PRELOAD"));
        assert!(!clean.contains_key("NODE_OPTIONS"));
        assert_eq!(clean.get("RUST_LOG").map(String::as_str), Some("info"));
    }

    #[test]
    fn secret_temp_file_guard_writes_and_removes_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let file_path;
        {
            let guard = SecretTempFileGuard::create_in(dir.path(), "tok.secret", b"top-secret")
                .unwrap();
            file_path = guard.path().to_path_buf();
            assert_eq!(std::fs::read(&file_path).unwrap(), b"top-secret");
        }
        assert!(!file_path.exists());
    }

    #[test]
    fn dual_loop_guard_trips_on_consecutive_and_oscillating_loops() {
        let mut guard = DualLoopGuard::default();
        assert_eq!(guard.record_and_check("read:a.rs"), LoopGuardVerdict::Allow);
        assert_eq!(guard.record_and_check("read:a.rs"), LoopGuardVerdict::Allow);
        assert!(matches!(
            guard.record_and_check("read:a.rs"),
            LoopGuardVerdict::Trip {
                reason: "consecutive_identical_tool_calls",
                ..
            }
        ));

        let mut osc = DualLoopGuard::new(3, 4, 10);
        for _ in 0..3 {
            assert_eq!(osc.record_and_check("step:A"), LoopGuardVerdict::Allow);
            assert_eq!(osc.record_and_check("step:B"), LoopGuardVerdict::Allow);
        }
        assert!(matches!(
            osc.record_and_check("step:A"),
            LoopGuardVerdict::Trip {
                reason: "sliding_window_loop_oscillation",
                ..
            }
        ));
    }
}
