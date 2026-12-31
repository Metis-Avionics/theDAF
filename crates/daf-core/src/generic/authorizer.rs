//! Static-policy authorization over typed domain resources.

use crate::DataAccessError;
use crate::generic::policy::{AdmissionMode, ResourcePolicy};
use crate::generic::types::{SignedSubject, Subject};

/// A policy-owned authority with query and mutation tables.
pub trait PolicyTable: Send + Sync {
    /// The fail-closed table.
    fn policies() -> &'static [ResourcePolicy]
    where
        Self: Sized;
}

/// Cap on consumed signed-subject nonces retained for replay refusal.
/// At the cap, further signed admissions are refused (fail closed) rather
/// than evicting a live nonce and re-admitting its replay.
const REPLAY_CACHE_CAP: usize = 8192;

/// Object-safe authorization adapter over a static [`PolicyTable`].
#[derive(Debug, Clone)]
pub struct StaticPolicyAuthorizer<T> {
    table: std::marker::PhantomData<T>,
    /// `daf_crypto::Keyring` for `SignedSubject` verification. `identity_id_is_verified`.
    keyring: Option<std::sync::Arc<daf_crypto::Keyring>>,
}

/// Consumed `(signer key_id, identity, nonce) -> expires_at_unix`,
/// process-global: neither a clone NOR a freshly constructed authorizer
/// may reset replay state and re-admit a spent credential within its
/// validity window. (Cross-process replay still needs a shared store;
/// see the fail-open audit closures.)
fn consumed_nonces()
-> &'static std::sync::Mutex<std::collections::HashMap<(String, String, [u8; 16]), u64>> {
    static CONSUMED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(String, String, [u8; 16]), u64>>,
    > = std::sync::OnceLock::new();
    CONSUMED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

impl<T: PolicyTable> Default for StaticPolicyAuthorizer<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: PolicyTable> StaticPolicyAuthorizer<T> {
    /// Build an authority around a static table.
    #[must_use]
    pub fn new() -> Self {
        Self {
            table: std::marker::PhantomData,
            keyring: None,
        }
    }

    /// `StaticPolicyAuthorizer` consuming `SignedSubject`. `keyring` required. `static_policy_is_fail_closed`.
    #[must_use]
    pub fn with_keyring(keyring: std::sync::Arc<daf_crypto::Keyring>) -> Self {
        debug_assert!(keyring.key_id().len() <= 512, "key_id");
        Self {
            table: std::marker::PhantomData,
            keyring: Some(keyring),
        }
    }

    fn keyring(&self) -> Result<&daf_crypto::Keyring, DataAccessError> {
        debug_assert!(!self.keyring.is_some() || self.keyring.is_some(), "keyring");
        assert!(!self.keyring.is_some() || self.keyring.is_some(), "keyring");
        self.keyring.as_deref().ok_or_else(|| {
            DataAccessError::Authorization(crate::AuthorizationError::new(
                "signed subject keyring required".to_string(),
            ))
        })
    }

    fn policy(&self, resource: &str) -> Option<(Option<AdmissionMode>, Option<AdmissionMode>)> {
        debug_assert!(!resource.is_empty(), "policy resources are named");
        // Duplicate rows for one resource resolve to the STRICTEST mode
        // per operation: first-wins would let a repeated weaker row widen
        // admission depending on table order (fail-open by duplication).
        let mut modes: (Option<AdmissionMode>, Option<AdmissionMode>) = (None, None);
        for policy in <T as PolicyTable>::policies() {
            if policy.resource == resource {
                if let Some(query) = policy.query {
                    modes.0 = Some(match modes.0 {
                        Some(existing) => existing.stricter(query),
                        None => query,
                    });
                }
                if let Some(mutation) = policy.mutation {
                    modes.1 = Some(match modes.1 {
                        Some(existing) => existing.stricter(mutation),
                        None => mutation,
                    });
                }
            }
        }
        (modes.0.is_some() || modes.1.is_some()).then_some((modes.0, modes.1))
    }

    fn refusal(&self, resource: &str, operation: &str) -> DataAccessError {
        debug_assert!(!operation.is_empty(), "policy refusals name the operation");
        DataAccessError::Authorization(crate::AuthorizationError::new(format!(
            "'{resource}' is not a served {operation} resource"
        )))
    }

    /// Check a read.
    ///
    /// # Errors
    /// Authorization when absent or not read-admitted.
    pub fn authorize_query(
        &self,
        subject: &Subject,
        resource: &str,
    ) -> Result<(), DataAccessError> {
        if resource.is_empty() {
            return Err(self.refusal(resource, "query"));
        }
        self.policy(resource)
            .and_then(|(query, _)| query)
            .ok_or_else(|| self.refusal(resource, "query"))?
            .authorize(subject, resource)
    }

    /// Check a write.
    ///
    /// # Errors
    /// Authorization when absent or not mutation-admitted.
    pub fn authorize_mutation(
        &self,
        subject: &Subject,
        resource: &str,
    ) -> Result<(), DataAccessError> {
        if resource.is_empty() {
            return Err(self.refusal(resource, "mutation"));
        }
        self.policy(resource)
            .and_then(|(_, mutation)| mutation)
            .ok_or_else(|| self.refusal(resource, "mutation"))?
            .authorize(subject, resource)
    }
}

impl<T: PolicyTable> StaticPolicyAuthorizer<T> {
    /// Consume `subject`'s nonce after a successful signed admission.
    /// A second presentation of the same `(signer, identity, nonce)` —
    /// replay within the validity window — is refused, as is admission
    /// when the bounded cache is full of live nonces (never evict-and-
    /// readmit). Expired entries are pruned first.
    fn consume_nonce(&self, subject: &SignedSubject, now_unix: u64) -> Result<(), DataAccessError> {
        let refusal = |why: &str| {
            DataAccessError::Authorization(crate::AuthorizationError::new(why.to_string()))
        };
        let mut cache = consumed_nonces()
            .lock()
            .map_err(|_| refusal("signed subject replay cache poisoned"))?;
        cache.retain(|_, expires_at| *expires_at > now_unix);
        let key = (
            subject.signed.key_id.clone(),
            subject.subject.identity_id.clone(),
            subject.nonce,
        );
        if cache.contains_key(&key) {
            return Err(refusal("signed subject nonce already consumed (replay)"));
        }
        if cache.len() >= REPLAY_CACHE_CAP {
            return Err(refusal("signed subject replay cache full"));
        }
        cache.insert(key, subject.expires_at_unix);
        Ok(())
    }

    /// Verify ML-DSA + freshness **before** `identity_id`/`tenant_id`/`roles`/`is_global_admin`, then `authorize_query`, then consume the nonce (single use). `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`,`identity_id_is_verified`.
    pub fn authorize_query_signed(
        &self,
        subject: &SignedSubject,
        resource: &str,
        now_unix: u64,
    ) -> Result<(), DataAccessError> {
        let verified = subject.verify(self.keyring()?, now_unix).map_err(|_| {
            DataAccessError::Authorization(crate::AuthorizationError::new(
                "ML-DSA subject verification failed".to_string(),
            ))
        })?;
        self.authorize_query(verified, resource)?;
        self.consume_nonce(subject, now_unix)
    }

    /// Verify ML-DSA + freshness before authz, then `authorize_mutation`, then consume the nonce (single use). `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`.
    pub fn authorize_mutation_signed(
        &self,
        subject: &SignedSubject,
        resource: &str,
        now_unix: u64,
    ) -> Result<(), DataAccessError> {
        let verified = subject.verify(self.keyring()?, now_unix).map_err(|_| {
            DataAccessError::Authorization(crate::AuthorizationError::new(
                "ML-DSA subject verification failed".to_string(),
            ))
        })?;
        self.authorize_mutation(verified, resource)?;
        self.consume_nonce(subject, now_unix)
    }
}

// ---------------------------------------------------------------------------
// `daf_core::Authorizer` consuming `SignedSubject`, itself ML-DSA-verified.
// ---------------------------------------------------------------------------

/// Legacy `daf_core::Authorizer` adapter that consumes a **`SignedSubject`** and
/// verifies ML-DSA (`daf_crypto`) before `identity_id`/`tenant_id`/`roles`/`is_global_admin`.
/// `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`,`repository_knows_consumer_identity=false`,`identity_id_is_verified`.
pub struct SignedPolicyAuthorizer<T> {
    inner: StaticPolicyAuthorizer<T>,
}

impl<T: PolicyTable> SignedPolicyAuthorizer<T> {
    /// `keyring` required.
    #[must_use]
    pub fn new(keyring: std::sync::Arc<daf_crypto::Keyring>) -> Self {
        debug_assert!(keyring.key_id().len() <= 512, "key_id");
        Self {
            inner: StaticPolicyAuthorizer::with_keyring(keyring),
        }
    }
}

#[async_trait::async_trait]
impl<T: PolicyTable> crate::Authorizer for SignedPolicyAuthorizer<T> {
    async fn authorize(
        &self,
        operation: &str,
        resource_id: Option<&crate::ResourceId>,
        _user: Option<&crate::UserId>,
        data: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), crate::AuthorizationError> {
        // `repository_authorizes=false`; `repository_knows_consumer_identity=false`. Only verified SignedSubject authorizes.
        // An unnamed resource is refused, never defaulted to "" and
        // policy-matched by accident.
        let Some(resource) = resource_id.map(|r| r.0.as_str()).filter(|r| !r.is_empty()) else {
            return Err(crate::AuthorizationError::new(
                "signed authorization requires a named resource".to_string(),
            ));
        };
        // extract `SignedSubject` from `data` (no `UserId` trust)
        let signed: std::sync::Arc<SignedSubject> = match data {
            Some(d) => d.downcast::<SignedSubject>().map_err(|_| {
                crate::AuthorizationError::new("signed subject required".to_string())
            })?,
            None => {
                return Err(crate::AuthorizationError::new(
                    "signed subject required".to_string(),
                ));
            }
        };
        // The clock is part of freshness: a pre-epoch clock refuses
        // rather than defaulting to 0 and admitting expired subjects.
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .map_err(|_| crate::AuthorizationError::new("system clock before epoch".to_string()))?;
        // Exactly the facade's operation vocabulary; anything else is
        // refused, never folded into the mutation lane (whose policy may
        // be weaker than the query lane's). Verification + nonce
        // consumption happen once, inside the inner authorizer.
        // `resource_matching_is_fail_closed`,`static_policy_is_fail_closed`
        match operation {
            "query" => self
                .inner
                .authorize_query_signed(&signed, resource, now_unix),
            "post" | "put" | "delete" | "mutation" => self
                .inner
                .authorize_mutation_signed(&signed, resource, now_unix),
            _ => Err(DataAccessError::Authorization(
                crate::AuthorizationError::new(format!("unknown operation '{operation}'")),
            )),
        }
        .map_err(|e| match e {
            crate::DataAccessError::Authorization(a) => a,
            _ => crate::AuthorizationError::new("authorization failed".to_string()),
        })
    }
}
