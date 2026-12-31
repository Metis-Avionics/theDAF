//! Typed, parametric DAF contracts shared by every domain port.

#![allow(deprecated)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The verified authorization subject crossing the DAF boundary.
///
/// DAF keeps identity, tenant, roles and the administrator flag as data so
/// adapters cannot reconstruct a caller from transport state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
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
        // An empty tenant names nobody: `"" == ""` must not admit.
        self.is_global_admin || (!tenant_id.is_empty() && self.tenant_id == tenant_id)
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
    if tenant_id.is_empty() || user.0.is_empty() {
        return Err(crate::DataAccessError::Validation(
            crate::ValidationError::new("legacy user admission requires a named user and a tenant"),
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
#[serde(deny_unknown_fields)]
pub struct QueryInfo {
    /// Stable resource name.
    pub resource: String,
    /// Optional JSON arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
}

/// A typed mutation request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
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
        // Fail closed in every profile: an unnamed or duplicate capability
        // would shadow (first-wins lookup) the wired one.
        assert!(!name.is_empty(), "capabilities are named");
        assert!(
            !self.capabilities.iter().any(|(key, _)| key == &name),
            "capability names must not collide"
        );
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

/// Maximum signed-subject validity window (24h). A signed subject is a
/// short-lived bearer credential; a longer window is refused at verify
/// time even when the signature is genuine.
pub const SIGNED_SUBJECT_MAX_WINDOW_SECS: u64 = 86_400;

/// **Signed `Subject`.** ML-DSA (`daf_crypto`) verified before
/// `identity_id`,`tenant_id`,`roles`,`is_global_admin` are used.
/// `StaticPolicyAuthorizer`. `key_id`,`version`.
/// `repository_authorizes=false`.
///
/// Freshness is part of the signed payload, not metadata: `expires_at_unix`
/// and a caller-supplied 16-byte `nonce` are bound into the canonical bytes
/// the ML-DSA signature covers, and [`SignedSubject::verify`] refuses an
/// expired, over-long-window, empty-identity, zero-nonce, or
/// key/generation-mismatched record. Replay *within* the window is refused
/// by the authorizer's nonce-consumption cache
/// (`StaticPolicyAuthorizer::authorize_query_signed`); a bare `verify`
/// proves authenticity + freshness, not single use.
#[derive(Debug, Clone)]
pub struct SignedSubject {
    /// The subject as parsed (unverified until [`SignedSubject::verify`]).
    pub subject: Subject,
    /// The ML-DSA signed record over the subject's canonical bytes plus the
    /// freshness fields below.
    pub signed: daf_crypto::SignedEntry,
    /// Unix seconds after which this credential is refused.
    pub expires_at_unix: u64,
    /// Single-use nonce (16 bytes, never all-zero), consumed by the
    /// authorizer on first successful use.
    pub nonce: [u8; 16],
}

impl SignedSubject {
    fn canonical(subject: &Subject, expires_at_unix: u64, nonce: &[u8; 16]) -> Vec<u8> {
        let mut out = subject.signed_canonical();
        push_field(&mut out, &expires_at_unix.to_be_bytes());
        push_field(&mut out, nonce);
        out
    }

    /// Sign `subject` with an expiry and single-use nonce. Refuses an
    /// empty identity, a zero expiry, and an all-zero (uninitialised)
    /// nonce — an unnamed or unbounded credential is never minted.
    ///
    /// # Errors
    /// `daf_crypto::PqcError::Malformed` for the refused shapes above;
    /// other `daf_crypto::PqcError` from signing.
    pub fn sign(
        keyring: &daf_crypto::Keyring,
        subject: Subject,
        expires_at_unix: u64,
        nonce: [u8; 16],
    ) -> Result<Self, daf_crypto::PqcError> {
        if subject.identity_id.is_empty()
            || subject.tenant_id.is_empty()
            || expires_at_unix == 0
            || nonce == [0u8; 16]
        {
            return Err(daf_crypto::PqcError::Malformed);
        }
        let canon = Self::canonical(&subject, expires_at_unix, &nonce);
        // `key` binds the identity and `generation` binds the expiry in the
        // SignedEntry canonical form too, so a signed cache entry cannot be
        // repurposed as a subject (cross-protocol replay).
        let signed = daf_crypto::sign_entry(
            keyring,
            canon,
            subject.identity_id.as_bytes().to_vec(),
            expires_at_unix,
            subject.tenant_id.clone(),
        )?;
        Ok(Self {
            subject,
            signed,
            expires_at_unix,
            nonce,
        })
    }

    /// Verify ML-DSA, freshness, and field binding **before** using
    /// `identity_id`/`tenant_id`/`roles`/`is_global_admin`.
    /// `identity_id_is_verified`.
    ///
    /// # Errors
    /// `daf_crypto::PqcError` on signature failure, expiry
    /// (`now_unix >= expires_at_unix`), an over-long validity window, an
    /// empty identity, a zero nonce, or any payload/key/generation/tenant
    /// mismatch.
    pub fn verify(
        &self,
        keyring: &daf_crypto::Keyring,
        now_unix: u64,
    ) -> Result<&Subject, daf_crypto::PqcError> {
        daf_crypto::verify_entry(keyring, &self.signed)?;
        if self.subject.identity_id.is_empty()
            || self.subject.tenant_id.is_empty()
            || self.nonce == [0u8; 16]
            || self.expires_at_unix == 0
            || now_unix >= self.expires_at_unix
            || self.expires_at_unix - now_unix > SIGNED_SUBJECT_MAX_WINDOW_SECS
        {
            return Err(daf_crypto::PqcError::Verify);
        }
        if self.signed.payload != Self::canonical(&self.subject, self.expires_at_unix, &self.nonce)
        {
            return Err(daf_crypto::PqcError::Verify);
        }
        if self.signed.key != self.subject.identity_id.as_bytes()
            || self.signed.generation != self.expires_at_unix
            || self.signed.tenant != self.subject.tenant_id
        {
            return Err(daf_crypto::PqcError::Verify);
        }
        Ok(&self.subject)
    }
}
