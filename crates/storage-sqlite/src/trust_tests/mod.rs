use super::*;
use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
use std::collections::HashMap;
use storage_core::{ApprovalActor, CapabilityGrantStore};
use zeroize::Zeroizing;

fn target_ref() -> Value {
    json!({
        "capability_ref": {
            "capability_id": "mail.send",
            "identity_kind": "PACKAGE_COMPONENT",
            "source": "test:litespm",
            "package_version": "1.0.0",
            "digest": DIGEST,
        },
        "target_digest": DIGEST,
        "execution_method": "STRUCTURED_API",
        "effect_id": "effect-1",
    })
}

#[derive(Default)]
struct MemorySecretCredentialBackend {
    values: Mutex<HashMap<String, Zeroizing<String>>>,
    fail_after_write: bool,
}

include!("part1.rs");
include!("part2.rs");
