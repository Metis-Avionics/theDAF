//! Generic DAF contracts for every typed domain.
//!
//! The typed plane is transport- and storage-blind. Adapters at its edge
//! perform resource routing, JSON parsing and B-281 pool denial; SQL and
//! domain compute stay with domain-owned functions.
pub mod access;
pub mod authorized;
pub mod authorizer;
pub mod contracts;
pub mod macros;
pub mod policy;
pub mod types;

pub use access::{
    DataAccess, DomainDataAccess, Idempotency, MutationAccess, QueryAccess, required_pool,
    subject_json_key, typed_access_row,
};
pub use authorized::PolicyAccess;
pub use authorizer::{PolicyTable, SignedPolicyAuthorizer, StaticPolicyAuthorizer};
pub use contracts::{MutationDomain, QueryDomain};
pub use policy::{AdmissionMode, ResourcePolicy};
pub use types::{
    MutationContext, MutationInfo, QueryInfo, SIGNED_SUBJECT_MAX_WINDOW_SECS, SignedSubject,
    Subject,
};
