//! Wave 5 Quick Win (`NG-P2-A5`): Cooperative Resource Lock Pool.
//! Coordinates shared-read and exclusive-write leases across parallel tasks/subagents
//! so concurrent turns never clobber the same file or workspace artifact.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum LockMode {
    SharedRead,
    ExclusiveWrite,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ResourceLease {
    pub resource_key: String,
    pub owner_id: String,
    pub mode: LockMode,
    pub expires_at_epoch_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LockAcquireOutcome {
    Acquired(ResourceLease),
    Conflict {
        held_by: Vec<String>,
        earliest_expiry_epoch_ms: u64,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ResourceLockPool {
    leases: HashMap<String, Vec<ResourceLease>>,
}

impl ResourceLockPool {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Purge all expired leases as of `now_epoch_ms`.
    pub(crate) fn sweep_expired(&mut self, now_epoch_ms: u64) -> usize {
        let mut removed = 0usize;
        self.leases.retain(|_, entries| {
            let before = entries.len();
            entries.retain(|lease| lease.expires_at_epoch_ms > now_epoch_ms);
            removed += before.saturating_sub(entries.len());
            !entries.is_empty()
        });
        removed
    }

    pub(crate) fn try_acquire(
        &mut self,
        resource_key: &str,
        owner_id: &str,
        mode: LockMode,
        now_epoch_ms: u64,
        ttl_ms: u64,
    ) -> LockAcquireOutcome {
        self.sweep_expired(now_epoch_ms);
        let key = resource_key.trim().to_owned();
        let expires_at_epoch_ms = now_epoch_ms.saturating_add(ttl_ms.max(1_000));
        let entries = self.leases.entry(key.clone()).or_default();

        // Check conflict against other owners.
        let mut conflicting_owners = Vec::new();
        let mut earliest_expiry = u64::MAX;
        for existing in entries.iter() {
            if existing.owner_id == owner_id {
                continue;
            }
            let conflicts = matches!(
                (existing.mode, mode),
                (LockMode::ExclusiveWrite, _) | (_, LockMode::ExclusiveWrite)
            );
            if conflicts {
                conflicting_owners.push(existing.owner_id.clone());
                earliest_expiry = earliest_expiry.min(existing.expires_at_epoch_ms);
            }
        }
        if !conflicting_owners.is_empty() {
            return LockAcquireOutcome::Conflict {
                held_by: conflicting_owners,
                earliest_expiry_epoch_ms: earliest_expiry,
            };
        }

        // Renew or upgrade existing lease for the same owner.
        if let Some(existing) = entries.iter_mut().find(|l| l.owner_id == owner_id) {
            existing.mode = mode;
            existing.expires_at_epoch_ms = expires_at_epoch_ms;
            return LockAcquireOutcome::Acquired(existing.clone());
        }

        let lease = ResourceLease {
            resource_key: key,
            owner_id: owner_id.to_owned(),
            mode,
            expires_at_epoch_ms,
        };
        entries.push(lease.clone());
        LockAcquireOutcome::Acquired(lease)
    }

    pub(crate) fn release(&mut self, resource_key: &str, owner_id: &str) -> bool {
        let Some(entries) = self.leases.get_mut(resource_key.trim()) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|l| l.owner_id != owner_id);
        let removed = entries.len() < before;
        if entries.is_empty() {
            self.leases.remove(resource_key.trim());
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_pool_allows_shared_reads_blocks_writes_and_expires_stale_leases() {
        let mut pool = ResourceLockPool::new();
        assert!(matches!(
            pool.try_acquire("src/main.rs", "agent-1", LockMode::SharedRead, 1_000, 5_000),
            LockAcquireOutcome::Acquired(_)
        ));
        assert!(matches!(
            pool.try_acquire("src/main.rs", "agent-2", LockMode::SharedRead, 1_500, 5_000),
            LockAcquireOutcome::Acquired(_)
        ));
        assert!(matches!(
            pool.try_acquire("src/main.rs", "agent-3", LockMode::ExclusiveWrite, 2_000, 5_000),
            LockAcquireOutcome::Conflict { ref held_by, .. } if held_by.len() == 2
        ));

        // After both read leases expire (t = 7_000), exclusive write succeeds.
        assert!(matches!(
            pool.try_acquire("src/main.rs", "agent-3", LockMode::ExclusiveWrite, 7_000, 5_000),
            LockAcquireOutcome::Acquired(_)
        ));
        assert!(pool.release("src/main.rs", "agent-3"));
    }
}
