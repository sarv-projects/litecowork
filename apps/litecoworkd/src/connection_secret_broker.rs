//! Daemon-private Connection secret broker.
//!
//! Resolves OS-keyring SecretRef bytes only inside an admitted brokered HTTP
//! call. The resolver is never re-exported to Operator handlers or Tauri.

use storage_core::{SecretKind, SecretRef, StoreError};
use storage_sqlite::SecretResolver;

/// Holds the only live [`SecretResolver`] used for Connection Invocations.
///
/// Generic (not `dyn`) so `with_secret` can stay scoped and object-safe issues
/// never force returning credential bytes across a trait object boundary.
pub struct ConnectionSecretBroker<R: SecretResolver> {
    resolver: R,
}

impl<R: SecretResolver> ConnectionSecretBroker<R> {
    pub fn new(resolver: R) -> Self {
        Self { resolver }
    }

    /// Invokes `f` with decoded secret bytes for the exact scoped SecretRef.
    /// Bytes are zeroized by the resolver before this returns.
    pub fn with_secret<T, F>(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref: &SecretRef,
        f: F,
    ) -> Result<T, StoreError>
    where
        F: FnOnce(&[u8]) -> Result<T, StoreError>,
    {
        self.resolver
            .with_secret(workspace_id, secret_kind, secret_ref, f)
    }
}

#[cfg(test)]
pub(crate) use connection_secret_broker_tests::MemoryResolver as TestMemorySecretResolver;

#[cfg(test)]
mod connection_secret_broker_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use storage_core::{SecretPlacement, SecretStore};
    use storage_sqlite::{KeystoreAvailability, OsSecretStore};
    use zeroize::Zeroizing;

    #[derive(Default)]
    pub(crate) struct MemoryResolver {
        values: Mutex<std::collections::HashMap<String, Zeroizing<Vec<u8>>>>,
    }

    impl MemoryResolver {
        fn key(workspace_id: &str, kind: SecretKind, secret_ref_id: &str) -> String {
            format!("{workspace_id}|{kind:?}|{secret_ref_id}")
        }
    }

    impl SecretStore for MemoryResolver {
        fn write(
            &self,
            workspace_id: &str,
            secret_kind: SecretKind,
            secret_bytes: &mut [u8],
        ) -> Result<SecretRef, StoreError> {
            let secret_ref_id = format!("secret_{}", "b".repeat(64));
            self.write_at(workspace_id, secret_kind, &secret_ref_id, secret_bytes)
        }

        fn write_idempotent(
            &self,
            workspace_id: &str,
            secret_kind: SecretKind,
            secret_ref_id: &str,
            secret_bytes: &mut [u8],
        ) -> Result<SecretRef, StoreError> {
            let key = Self::key(workspace_id, secret_kind, secret_ref_id);
            let mut guard = self.values.lock().expect("resolver lock");
            if let Some(existing) = guard.get(&key) {
                if existing.as_slice() != secret_bytes {
                    secret_bytes.fill(0);
                    return Err(StoreError::Integrity(
                        "preallocated SecretRef already contains different content".to_owned(),
                    ));
                }
            } else {
                guard.insert(key, Zeroizing::new(secret_bytes.to_vec()));
            }
            secret_bytes.fill(0);
            Ok(SecretRef {
                secret_ref_id: secret_ref_id.to_owned(),
                provider_ref: format!("memory:{secret_ref_id}"),
                placement: SecretPlacement::LocalOnly,
            })
        }

        fn remove(
            &self,
            workspace_id: &str,
            secret_kind: SecretKind,
            secret_ref: &SecretRef,
        ) -> Result<(), StoreError> {
            let key = Self::key(workspace_id, secret_kind, &secret_ref.secret_ref_id);
            self.values.lock().expect("resolver lock").remove(&key);
            Ok(())
        }
    }

    impl SecretResolver for MemoryResolver {
        fn with_secret<T, F>(
            &self,
            workspace_id: &str,
            secret_kind: SecretKind,
            secret_ref: &SecretRef,
            f: F,
        ) -> Result<T, StoreError>
        where
            F: FnOnce(&[u8]) -> Result<T, StoreError>,
        {
            let key = Self::key(workspace_id, secret_kind, &secret_ref.secret_ref_id);
            let guard = self.values.lock().expect("resolver lock");
            let bytes = guard.get(&key).ok_or(StoreError::NotFound)?;
            f(bytes.as_slice())
        }
    }

    #[test]
    fn connection_secret_broker_resolves_only_through_the_held_resolver() {
        let store = Arc::new(MemoryResolver::default());
        let mut secret = b"github-access-token".to_vec();
        let secret_ref = store
            .write_at(
                "ws-1",
                SecretKind::Token,
                &format!("secret_{}", "c".repeat(64)),
                &mut secret,
            )
            .expect("write_at");
        assert!(secret.iter().all(|b| *b == 0));

        let broker = ConnectionSecretBroker::new(Arc::clone(&store));
        let leaked = broker
            .with_secret("ws-1", SecretKind::Token, &secret_ref, |bytes| {
                assert_eq!(bytes, b"github-access-token");
                // Return only a non-secret digest length to prove the broker
                // surface does not need to copy bytes outward.
                Ok(bytes.len())
            })
            .expect("broker resolve");
        assert_eq!(leaked, "github-access-token".len());

        store
            .remove("ws-1", SecretKind::Token, &secret_ref)
            .expect("remove");
        store
            .remove("ws-1", SecretKind::Token, &secret_ref)
            .expect("idempotent remove");
        assert!(matches!(
            broker.with_secret("ws-1", SecretKind::Token, &secret_ref, |_| Ok(())),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn connection_secret_broker_secret_ref_debug_has_no_byte_field() {
        let secret_ref = SecretRef {
            secret_ref_id: format!("secret_{}", "d".repeat(64)),
            provider_ref: "os-keyring:v1:abc".to_owned(),
            placement: SecretPlacement::LocalOnly,
        };
        let debug = format!("{secret_ref:?}");
        assert!(debug.contains("secret_ref_id"));
        assert!(!debug.contains("secret_bytes"));
        assert!(!debug.contains("token"));
    }

    #[test]
    fn os_secret_store_probe_availability_is_a_closed_enum() {
        // Exercising the real OS backend may be Available or Unavailable in CI;
        // both are valid probe outcomes and never return secret material.
        let availability = OsSecretStore.probe_availability();
        assert!(matches!(
            availability,
            KeystoreAvailability::Available | KeystoreAvailability::Unavailable
        ));
    }
}
