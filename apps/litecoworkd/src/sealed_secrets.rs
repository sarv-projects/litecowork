//! Wave 5 Quick Wins:
//! 1. `NG-P3-F18` Sealed Secrets Vault: issues opaque `sealed://sec_<id>` handles so raw
//!    secret bytes never enter LLM prompts, tool arguments, or SQLite transcripts, and
//!    zeroizes secret material on revoke or Drop.
//! 2. `NG-P4-08` Consequences Block Builder: produces a deterministic, user-facing
//!    consequences summary before `Standard` or `HardBoundary` approvals.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zeroize::Zeroize;

pub(crate) const SEALED_SECRET_PREFIX: &str = "sealed://sec_";

#[derive(Clone)]
struct SealedSecretEntry {
    label: String,
    scope_workspace_id: String,
    value: Vec<u8>,
}

impl Drop for SealedSecretEntry {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

/// In-memory sealed secret registry keyed by opaque `sealed://sec_<id>` handles.
#[derive(Default)]
pub(crate) struct SealedSecretVault {
    next_id: u64,
    entries: HashMap<String, SealedSecretEntry>,
}

impl SealedSecretVault {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn seal(
        &mut self,
        workspace_id: &str,
        label: &str,
        secret_bytes: Vec<u8>,
    ) -> String {
        self.next_id = self.next_id.saturating_add(1);
        let handle = format!("{SEALED_SECRET_PREFIX}{}", self.next_id);
        self.entries.insert(
            handle.clone(),
            SealedSecretEntry {
                label: label.to_owned(),
                scope_workspace_id: workspace_id.to_owned(),
                value: secret_bytes,
            },
        );
        handle
    }

    /// Resolve a sealed handle only if the requesting `workspace_id` matches its scope.
    pub(crate) fn resolve_for_workspace(
        &self,
        handle: &str,
        workspace_id: &str,
    ) -> Option<&[u8]> {
        if !handle.starts_with(SEALED_SECRET_PREFIX) {
            return None;
        }
        let entry = self.entries.get(handle)?;
        if entry.scope_workspace_id != workspace_id {
            return None;
        }
        Some(&entry.value)
    }

    pub(crate) fn label(&self, handle: &str) -> Option<&str> {
        self.entries.get(handle).map(|e| e.label.as_str())
    }

    pub(crate) fn revoke(&mut self, handle: &str) -> bool {
        self.entries.remove(handle).is_some()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum ActionBlastRadius {
    LocalWorkspace,
    HostSystem,
    ExternalNetwork,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ConsequencesBlock {
    pub action_summary: String,
    pub reversible: bool,
    pub blast_radius: ActionBlastRadius,
    pub rollback_hint: String,
    pub warnings: Vec<String>,
}

/// `NG-P4-08`: Construct a deterministic, human-readable consequences block for approval cards.
pub(crate) fn build_consequences_block(
    action_summary: &str,
    reversible: bool,
    blast_radius: ActionBlastRadius,
    has_untrusted_input: bool,
) -> ConsequencesBlock {
    let rollback_hint = if reversible {
        "Revertible via hidden-ref checkpoint or workspace restore.".to_owned()
    } else {
        "Irreversible once executed; verify target paths and remote side effects before approving."
            .to_owned()
    };

    let mut warnings = Vec::new();
    if !reversible {
        warnings.push("Destructive or externally visible action cannot be undone automatically.".to_owned());
    }
    if blast_radius == ActionBlastRadius::ExternalNetwork {
        warnings.push("Action contacts external network endpoints outside this device.".to_owned());
    } else if blast_radius == ActionBlastRadius::HostSystem {
        warnings.push("Action affects host OS state outside the active workspace.".to_owned());
    }
    if has_untrusted_input {
        warnings.push("Derived from untrusted external content; auto-approval is disabled.".to_owned());
    }

    ConsequencesBlock {
        action_summary: action_summary.trim().to_owned(),
        reversible,
        blast_radius,
        rollback_hint,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_vault_enforces_workspace_scope_and_revoke() {
        let mut vault = SealedSecretVault::new();
        let handle = vault.seal("ws-1", "DEPLOY_TOKEN", b"super-secret".to_vec());
        assert!(handle.starts_with(SEALED_SECRET_PREFIX));
        assert_eq!(vault.label(&handle), Some("DEPLOY_TOKEN"));
        assert_eq!(
            vault.resolve_for_workspace(&handle, "ws-1"),
            Some(b"super-secret".as_slice())
        );
        assert_eq!(vault.resolve_for_workspace(&handle, "ws-2"), None);
        assert!(vault.revoke(&handle));
        assert_eq!(vault.resolve_for_workspace(&handle, "ws-1"), None);
    }

    #[test]
    fn consequences_block_flags_irreversible_external_and_untrusted_actions() {
        let block = build_consequences_block(
            "git push --force origin main",
            false,
            ActionBlastRadius::ExternalNetwork,
            true,
        );
        assert!(!block.reversible);
        assert_eq!(block.warnings.len(), 3);
        assert!(block.rollback_hint.contains("Irreversible"));
    }
}
