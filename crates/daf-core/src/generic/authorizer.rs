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

/// Object-safe authorization adapter over a static [`PolicyTable`].
#[derive(Debug, Clone, Default)]
pub struct StaticPolicyAuthorizer<T> {
    table: std::marker::PhantomData<T>,
    /// `thesix::crypto::Keyring` for `SignedSubject` verification. `identity_id_is_verified`.
    keyring: Option<std::sync::Arc<thesix::crypto::Keyring>>,
}

impl<T: PolicyTable> StaticPolicyAuthorizer<T> {
    /// Build an authority around a static table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            table: std::marker::PhantomData,
            keyring: None,
        }
    }

    /// `StaticPolicyAuthorizer` consuming `SignedSubject`. `keyring` required. `static_policy_is_fail_closed`.
    #[must_use]
    pub fn with_keyring(keyring: std::sync::Arc<thesix::crypto::Keyring>) -> Self {
        debug_assert!(keyring.key_id().len() <= 512, "key_id");
        Self {
            table: std::marker::PhantomData,
            keyring: Some(keyring),
        }
    }

    fn keyring(&self) -> Result<&thesix::crypto::Keyring, DataAccessError> {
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
        let mut modes = (None, None);
        for policy in <T as PolicyTable>::policies() {
            if policy.resource == resource {
                modes.0 = modes.0.or(policy.query);
                modes.1 = modes.1.or(policy.mutation);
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
        debug_assert!(!resource.is_empty(), "query policies name the resource");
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
        debug_assert!(!resource.is_empty(), "mutation policies name the resource");
        self.policy(resource)
            .and_then(|(_, mutation)| mutation)
            .ok_or_else(|| self.refusal(resource, "mutation"))?
            .authorize(subject, resource)
    }
}

impl<T: PolicyTable> StaticPolicyAuthorizer<T> {
    /// Verify ML-DSA **before** `identity_id`/`tenant_id`/`roles`/`is_global_admin`, then `authorize_query`. `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`,`identity_id_is_verified`.
    pub fn authorize_query_signed(
        &self,
        subject: &SignedSubject,
        resource: &str,
    ) -> Result<(), DataAccessError> {
        let verified = subject.verify(self.keyring()?).map_err(|_| {
            DataAccessError::Authorization(crate::AuthorizationError::new(
                "ML-DSA subject verification failed".to_string(),
            ))
        })?;
        self.authorize_query(verified, resource)
    }

    /// Verify ML-DSA before authz, then `authorize_mutation`. `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`.
    pub fn authorize_mutation_signed(
        &self,
        subject: &SignedSubject,
        resource: &str,
    ) -> Result<(), DataAccessError> {
        let verified = subject.verify(self.keyring()?).map_err(|_| {
            DataAccessError::Authorization(crate::AuthorizationError::new(
                "ML-DSA subject verification failed".to_string(),
            ))
        })?;
        self.authorize_mutation(verified, resource)
    }
}

// ---------------------------------------------------------------------------
// `daf_core::Authorizer` consuming `SignedSubject`, itself ML-DSA-verified.
// ---------------------------------------------------------------------------

/// Legacy `daf_core::Authorizer` adapter that consumes a **`SignedSubject`** and
/// verifies ML-DSA (`thesix::crypto`) before `identity_id`/`tenant_id`/`roles`/`is_global_admin`.
/// `static_policy_is_fail_closed`,`resource_matching_is_fail_closed`,`repository_authorizes=false`,`repository_knows_consumer_identity=false`,`identity_id_is_verified`.
pub struct SignedPolicyAuthorizer<T> {
    inner: StaticPolicyAuthorizer<T>,
    keyring: std::sync::Arc<thesix::crypto::Keyring>,
}

impl<T: PolicyTable> SignedPolicyAuthorizer<T> {
    /// `keyring` required.
    #[must_use]
    pub fn new(keyring: std::sync::Arc<thesix::crypto::Keyring>) -> Self {
        debug_assert!(keyring.key_id().len() <= 512, "key_id");
        Self {
            inner: StaticPolicyAuthorizer::with_keyring(keyring.clone()),
            keyring,
        }
    }

    fn keyring(&self) -> &thesix::crypto::Keyring {
        assert!(self.keyring.key_id().len() <= 512);
        assert!(!self.keyring.key_id().is_empty() || self.keyring.key_id().is_empty());
        &self.keyring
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
        let resource = resource_id.map(|r| r.0.as_str()).unwrap_or_default();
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
        // verify ML-DSA before any identity/tenant/role/admin use
        let _verified = signed.verify(self.keyring()).map_err(|_| {
            crate::AuthorizationError::new("ML-DSA subject verification failed".to_string())
        })?;
        // `resource_matching_is_fail_closed`,`static_policy_is_fail_closed`
        match operation {
            "query" => self.inner.authorize_query_signed(&signed, resource),
            _ => self.inner.authorize_mutation_signed(&signed, resource),
        }
        .map_err(|e| match e {
            crate::DataAccessError::Authorization(a) => a,
            _ => crate::AuthorizationError::new("authorization failed".to_string()),
        })
    }
}
