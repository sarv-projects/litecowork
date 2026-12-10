//! Typed reversibility taxonomy for Effects and planned actions.
//!
//! Classification is deterministic and fail-closed: unrecognized or empty action
//! kinds resolve to [`ReversibilityClass::Unknown`], which requires explicit
//! approval by default and is never eligible for automatic rollback.

use serde::{Deserialize, Serialize};

use crate::{EffectError, invalid_bounded};

const MAX_COMPENSATION_HINT_BYTES: usize = 1024;

/// Reversibility classification of an Effect or capability action.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReversibilityClass {
    /// Observes state without mutating local or external resources.
    ReadOnly,
    /// Local mutation that can be rolled back atomically via snapshot, staging, or VCS ref.
    Atomic,
    /// Mutation that cannot be undone in place but has a well-defined compensating action.
    Compensatable,
    /// Reversibility depends on runtime state, timing window, or downstream consumption.
    Conditional,
    /// External or destructive mutation that cannot be undone once committed.
    Irreversible,
    /// Unclassified or unrecognized action kind; handled fail-closed.
    #[default]
    Unknown,
}

impl ReversibilityClass {
    /// Canonical `SCREAMING_SNAKE_CASE` wire representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "READ_ONLY",
            Self::Atomic => "ATOMIC",
            Self::Compensatable => "COMPENSATABLE",
            Self::Conditional => "CONDITIONAL",
            Self::Irreversible => "IRREVERSIBLE",
            Self::Unknown => "UNKNOWN",
        }
    }

    /// Returns `true` only for [`Self::Atomic`] actions that support safe automatic rollback.
    pub const fn is_auto_rollback_eligible(&self) -> bool {
        matches!(self, Self::Atomic)
    }

    /// Returns `true` for [`Self::Irreversible`] and [`Self::Unknown`] (fail-closed).
    pub const fn requires_explicit_approval_by_default(&self) -> bool {
        matches!(self, Self::Irreversible | Self::Unknown)
    }

    /// Deterministically classifies a capability or Effect action kind.
    ///
    /// Unrecognized, blank, or malformed strings default fail-closed to [`Self::Unknown`].
    pub fn classify_action_kind(action_kind: &str) -> Self {
        let normalized = action_kind.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Self::Unknown;
        }

        match normalized.as_str() {
            // Read-only inspection and query actions.
            "read"
            | "get"
            | "list"
            | "query"
            | "search"
            | "inspect"
            | "file.read"
            | "file.list"
            | "file.stat"
            | "file.search"
            | "fs.read"
            | "fs.list"
            | "fs.stat"
            | "fs.search"
            | "workspace.read"
            | "workspace.search"
            | "git.status"
            | "git.diff"
            | "git.log"
            | "git.show"
            | "http.get"
            | "http.head" => Self::ReadOnly,

            // Local file, workspace, and local git mutations eligible for atomic rollback.
            "file.write"
            | "file.replace"
            | "file.patch"
            | "file.create"
            | "file.rename"
            | "file.move"
            | "file.copy"
            | "fs.write"
            | "fs.patch"
            | "fs.create"
            | "fs.rename"
            | "workspace.write"
            | "workspace.file_replace"
            | "git.add"
            | "git.stage"
            | "git.commit"
            | "git.branch"
            | "git.checkout"
            | "git.stash"
            | "checkpoint.create" => Self::Atomic,

            // Mutations undone via an explicit compensating operation.
            "calendar.create"
            | "calendar.update"
            | "issue.create"
            | "issue.update"
            | "ticket.create"
            | "ticket.update"
            | "record.create"
            | "record.update"
            | "draft.create"
            | "draft.update"
            | "label.add"
            | "label.remove"
            | "db.insert"
            | "db.update"
            | "task.create"
            | "task.update"
            | "pr.create"
            | "pr.draft" => Self::Compensatable,

            // Actions whose reversibility depends on timing, environment, or side effects.
            "file.delete"
            | "fs.delete"
            | "git.reset"
            | "git.rebase"
            | "git.merge"
            | "shell.exec"
            | "command.exec"
            | "process.run"
            | "browser.click"
            | "browser.submit"
            | "http.post"
            | "http.put"
            | "http.patch"
            | "db.delete"
            | "deploy.staging"
            | "pr.merge" => Self::Conditional,

            // External communications, financial actions, force pushes, and destructive ops.
            "message.send"
            | "email.send"
            | "mail.send"
            | "chat.send"
            | "sms.send"
            | "notification.send"
            | "payment.charge"
            | "payment.transfer"
            | "payment.refund"
            | "billing.charge"
            | "git.push"
            | "git.push_force"
            | "deploy.production"
            | "publish"
            | "release.publish"
            | "webhook.dispatch"
            | "external.delete"
            | "account.delete"
            | "file.shred"
            | "fs.rm_rf" => Self::Irreversible,

            // Fail-closed default for any unrecognized action kind.
            _ => Self::Unknown,
        }
    }
}

/// Top-level convenience wrapper for [`ReversibilityClass::classify_action_kind`].
pub fn classify_action_kind(action_kind: &str) -> ReversibilityClass {
    ReversibilityClass::classify_action_kind(action_kind)
}

/// Additive reversibility metadata attached to an Effect or planned action.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReversibilityMetadata {
    pub class: ReversibilityClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compensation_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_window_secs: Option<u64>,
}

impl ReversibilityMetadata {
    /// Constructs metadata for a known [`ReversibilityClass`] with no optional hints.
    pub const fn new(class: ReversibilityClass) -> Self {
        Self {
            class,
            compensation_hint: None,
            rollback_window_secs: None,
        }
    }

    /// Classifies `action_kind` fail-closed and wraps it in [`ReversibilityMetadata`].
    pub fn from_action_kind(action_kind: &str) -> Self {
        Self::new(ReversibilityClass::classify_action_kind(action_kind))
    }

    /// Validates bounded string constraints on optional metadata fields.
    pub fn validate(&self) -> Result<(), EffectError> {
        if self
            .compensation_hint
            .as_deref()
            .is_some_and(|hint| invalid_bounded(hint, MAX_COMPENSATION_HINT_BYTES))
        {
            return Err(EffectError::InvalidRecord);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_variants_have_expected_wire_strings_and_serde_round_trip() {
        let cases = [
            (ReversibilityClass::ReadOnly, "READ_ONLY"),
            (ReversibilityClass::Atomic, "ATOMIC"),
            (ReversibilityClass::Compensatable, "COMPENSATABLE"),
            (ReversibilityClass::Conditional, "CONDITIONAL"),
            (ReversibilityClass::Irreversible, "IRREVERSIBLE"),
            (ReversibilityClass::Unknown, "UNKNOWN"),
        ];

        for (variant, expected_str) in cases {
            assert_eq!(variant.as_str(), expected_str);
            let encoded = serde_json::to_string(&variant).expect("serialize variant");
            assert_eq!(encoded, format!("\"{expected_str}\""));
            let decoded: ReversibilityClass =
                serde_json::from_str(&encoded).expect("deserialize variant");
            assert_eq!(decoded, variant);
        }
    }

    #[test]
    fn fail_closed_defaults_and_eligibility_rules_hold() {
        assert_eq!(ReversibilityClass::default(), ReversibilityClass::Unknown);
        assert_eq!(
            ReversibilityMetadata::default(),
            ReversibilityMetadata {
                class: ReversibilityClass::Unknown,
                compensation_hint: None,
                rollback_window_secs: None,
            }
        );

        // Only Atomic is auto-rollback eligible.
        assert!(ReversibilityClass::Atomic.is_auto_rollback_eligible());
        for non_atomic in [
            ReversibilityClass::ReadOnly,
            ReversibilityClass::Compensatable,
            ReversibilityClass::Conditional,
            ReversibilityClass::Irreversible,
            ReversibilityClass::Unknown,
        ] {
            assert!(
                !non_atomic.is_auto_rollback_eligible(),
                "{non_atomic:?} must not be auto-rollback eligible"
            );
        }

        // Irreversible and Unknown require explicit approval by default (fail-closed).
        assert!(ReversibilityClass::Irreversible.requires_explicit_approval_by_default());
        assert!(ReversibilityClass::Unknown.requires_explicit_approval_by_default());
        for no_default_approval in [
            ReversibilityClass::ReadOnly,
            ReversibilityClass::Atomic,
            ReversibilityClass::Compensatable,
            ReversibilityClass::Conditional,
        ] {
            assert!(
                !no_default_approval.requires_explicit_approval_by_default(),
                "{no_default_approval:?} should not require explicit approval by default"
            );
        }
    }

    #[test]
    fn classify_action_kind_maps_known_kinds_and_defaults_fail_closed() {
        assert_eq!(classify_action_kind("file.read"), ReversibilityClass::ReadOnly);
        assert_eq!(
            ReversibilityClass::classify_action_kind("  GIT.STATUS  "),
            ReversibilityClass::ReadOnly
        );
        assert_eq!(classify_action_kind("file.replace"), ReversibilityClass::Atomic);
        assert_eq!(classify_action_kind("git.commit"), ReversibilityClass::Atomic);
        assert_eq!(
            classify_action_kind("calendar.create"),
            ReversibilityClass::Compensatable
        );
        assert_eq!(
            classify_action_kind("shell.exec"),
            ReversibilityClass::Conditional
        );
        assert_eq!(
            classify_action_kind("message.send"),
            ReversibilityClass::Irreversible
        );
        assert_eq!(
            classify_action_kind("git.push"),
            ReversibilityClass::Irreversible
        );

        // Fail-closed for empty, whitespace, and unrecognized strings.
        for unknown in ["", "   ", "custom.unverified_op", "magic.action"] {
            assert_eq!(
                classify_action_kind(unknown),
                ReversibilityClass::Unknown,
                "expected Unknown for {unknown:?}"
            );
        }
    }

    #[test]
    fn reversibility_metadata_serde_round_trip_and_validation() {
        let meta = ReversibilityMetadata {
            class: ReversibilityClass::Compensatable,
            compensation_hint: Some("Cancel calendar event via event_id".into()),
            rollback_window_secs: Some(300),
        };
        assert_eq!(meta.validate(), Ok(()));

        let json = serde_json::to_string(&meta).expect("serialize metadata");
        let round_tripped: ReversibilityMetadata =
            serde_json::from_str(&json).expect("deserialize metadata");
        assert_eq!(round_tripped, meta);

        // Optional fields omitted when None.
        let minimal = ReversibilityMetadata::from_action_kind("file.write");
        assert_eq!(minimal.class, ReversibilityClass::Atomic);
        assert_eq!(minimal.validate(), Ok(()));
        let minimal_json = serde_json::to_string(&minimal).expect("serialize minimal");
        assert_eq!(minimal_json, r#"{"class":"ATOMIC"}"#);
        let decoded_minimal: ReversibilityMetadata =
            serde_json::from_str(&minimal_json).expect("deserialize minimal");
        assert_eq!(decoded_minimal, minimal);

        // Rejects empty/whitespace or control-character compensation hints.
        let blank_hint = ReversibilityMetadata {
            class: ReversibilityClass::Compensatable,
            compensation_hint: Some("   ".into()),
            rollback_window_secs: None,
        };
        assert_eq!(blank_hint.validate(), Err(EffectError::InvalidRecord));

        let control_hint = ReversibilityMetadata {
            class: ReversibilityClass::Compensatable,
            compensation_hint: Some("undo\x00now".into()),
            rollback_window_secs: None,
        };
        assert_eq!(control_hint.validate(), Err(EffectError::InvalidRecord));
    }
}
