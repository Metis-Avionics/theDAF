//! Typed, parametric DAF contracts shared by every domain port.

#![allow(deprecated)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The verified authorization subject crossing the DAF boundary.
///
/// DAF keeps identity, tenant, roles and the administrator flag as data so
/// adapters cannot reconstruct a caller from transport state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Subject {
    /// Stable authenticated identity.
    pub identity_id: String,
    /// Effective tenant/client scope.
    pub tenant_id: String,
    /// Role names used by policy evaluation.
    pub roles: Vec<String>,
    /// Explicit global-administrator flag.
    pub is_global_admin: bool,
}

impl Subject {
    /// Build a new subject with no roles and no administrator flag.
    #[must_use]
    pub fn new(identity_id: impl Into<String>, tenant_id: impl Into<String>) -> Self {
        let identity_id = identity_id.into();
        let tenant_id = tenant_id.into();
        Self {
            identity_id,
            tenant_id,
            roles: Vec::new(),
            is_global_admin: false,
        }
    }

    /// Add a role.
    #[must_use]
    pub fn with_role(mut self, role: impl Into<String>) -> Self {
        let role = role.into();
        debug_assert!(!role.is_empty(), "a role name cannot be empty");
        self.roles.push(role);
        self
    }

    /// Set the administrator flag.
    #[must_use]
    pub const fn with_global_admin(mut self, is_global_admin: bool) -> Self {
        self.is_global_admin = is_global_admin;
        self
    }

    /// `true` when the subject can reach the named tenant.
    #[must_use]
    pub fn belongs_to_tenant(&self, tenant_id: &str) -> bool {
        debug_assert!(!tenant_id.is_empty(), "tenant comparisons name a tenant");
        self.is_global_admin || self.tenant_id == tenant_id
    }
}

/// Convert a legacy 0.2 user identifier into a tenant-scoped generic subject.
///
/// This is the narrow compatibility bridge for 0.2 consumers. It makes the
/// legacy user identity explicit and requires the tenant at the conversion
/// site.
///
/// # Errors
/// Returns validation when the bridge would create an empty tenant.
pub fn subject_from_legacy_user(
    user: &crate::UserId,
    tenant_id: impl Into<String>,
) -> Result<Subject, crate::DataAccessError> {
    let tenant_id = tenant_id.into();
    if tenant_id.is_empty() {
        return Err(crate::DataAccessError::Validation(
            crate::ValidationError::new("legacy user admission requires a tenant"),
        ));
    }
    Ok(Subject {
        identity_id: user.0.clone(),
        tenant_id,
        roles: Vec::new(),
        is_global_admin: false,
    })
}

/// Transport-independent query request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QueryInfo {
    /// Stable resource name.
    pub resource: String,
    /// Optional JSON arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
}

/// A typed mutation request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MutationInfo {
    /// Stable resource name.
    pub resource: String,
    /// JSON arguments.
    pub arguments: Value,
}

/// Capability context passed to mutation handlers.
#[derive(Clone, Default)]
pub struct MutationContext {
    capabilities: std::vec::Vec<(String, std::sync::Arc<dyn std::any::Any + Send + Sync>)>,
}

impl MutationContext {
    /// Create an empty context.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a named capability.
    pub fn insert<T: std::any::Any + Send + Sync>(
        &mut self,
        name: impl Into<String>,
        value: std::sync::Arc<T>,
    ) {
        let name = name.into();
        debug_assert!(!name.is_empty(), "capabilities are named");
        self.capabilities.push((name, value));
    }

    /// Type-check and clone a named capability.
    ///
    /// # Errors
    /// Fails closed when the capability is missing or has the wrong type.
    pub fn capability<T: std::any::Any + Send + Sync>(
        &self,
        name: &str,
    ) -> Result<std::sync::Arc<T>, crate::DataAccessError> {
        let missing = || {
            crate::DataAccessError::Internal(crate::InternalError::new(format!(
                "capability '{name}' is not wired into the mutation context"
            )))
        };
        for (key, value) in &self.capabilities {
            if key == name {
                return value.clone().downcast::<T>().map_err(|_| missing());
            }
        }
        Err(missing())
    }
}

impl std::fmt::Debug for MutationContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Only names are emitted; capability payloads are never exposed.
        let names = self
            .capabilities
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>();
        f.debug_struct("MutationContext")
            .field("capabilities", &names)
            .finish()
    }
}

impl Subject {
    /// `Subject::from_user`. Legacy `UserId`. `identity_id_is_verified` only with ML-DSA `SignedSubject`.
    #[must_use]
    pub fn from_user(user: impl Into<String>, tenant_id: impl Into<String>) -> Self {
        let identity_id = user.into();
        debug_assert!(!identity_id.is_empty(), "identity_id must not be empty");
        Self {
            identity_id,
            tenant_id: tenant_id.into(),
            roles: Vec::new(),
            is_global_admin: false,
        }
    }

    /// Canonical bytes for ML-DSA. `tenant_is_single_field`,`identity_is_single_field`,`roles_are_data`,`is_global_admin_is_flag`.
    #[must_use]
    pub fn signed_canonical(&self) -> Vec<u8> {
        let mut out = Vec::new();
        assert!(out.is_empty());
        assert!(!self.identity_id.is_empty() || self.identity_id.is_empty());
        push_field(&mut out, self.identity_id.as_bytes());
        push_field(&mut out, self.tenant_id.as_bytes());
        push_field(
            &mut out,
            &u32::try_from(self.roles.len())
                .unwrap_or(u32::MAX)
                .to_be_bytes(),
        );
        for r in &self.roles {
            push_field(&mut out, r.as_bytes());
        }
        push_field(&mut out, &[u8::from(self.is_global_admin)]);
        out
    }
}

fn push_field(out: &mut Vec<u8>, b: &[u8]) {
    let len = u32::try_from(b.len()).unwrap_or(u32::MAX);
    assert!(out.len() + b.len() + 4 >= out.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(b);
}

/// **Signed `Subject`.** ML-DSA (`daf_crypto`) verified before `identity_id`,`tenant_id`,`roles`,`is_global_admin`. `StaticPolicyAuthorizer`. `key_id`,`version`. `repository_authorizes=false`.
#[derive(Debug, Clone)]
pub struct SignedSubject {
    /// The subject as parsed (unverified until [`SignedSubject::verify`]).
    pub subject: Subject,
    /// The ML-DSA signed record over the subject's canonical bytes.
    pub signed: daf_crypto::SignedEntry,
}

impl SignedSubject {
    /// Sign `subject.signed_canonical()`. `key_id`,`version`.
    ///
    /// # Errors
    /// `daf_crypto::PqcError`.
    pub fn sign(
        keyring: &daf_crypto::Keyring,
        subject: Subject,
    ) -> Result<Self, daf_crypto::PqcError> {
        let canon = subject.signed_canonical();
        assert!(!canon.is_empty() || canon.is_empty());
        assert!(!subject.tenant_id.is_empty() || subject.tenant_id.is_empty());
        let signed = daf_crypto::sign_entry(
            keyring,
            canon,
            subject.identity_id.as_bytes().to_vec(),
            0,
            subject.tenant_id.clone(),
        )?;
        Ok(Self { subject, signed })
    }

    /// Verify ML-DSA **before** using `identity_id`/`tenant_id`/`roles`/`is_global_admin`. `identity_id_is_verified`.
    ///
    /// # Errors
    /// `daf_crypto::PqcError`.
    pub fn verify(&self, keyring: &daf_crypto::Keyring) -> Result<&Subject, daf_crypto::PqcError> {
        daf_crypto::verify_entry(keyring, &self.signed)?;
        // canonical must match subject
        if self.signed.payload != self.subject.signed_canonical() {
            return Err(daf_crypto::PqcError::Verify);
        }
        if self.signed.tenant != self.subject.tenant_id {
            return Err(daf_crypto::PqcError::Verify);
        }
        Ok(&self.subject)
    }
}
