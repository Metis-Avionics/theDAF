//! `daf-licence`: disclosed licence enforcement for the Data Access
//! Factory.
//!
//! A licensed service built on theDAF holds a **licence token**: a
//! small JSON file carrying readable claims (licensee, scope of use,
//! issue/expiry dates, grace period), signed by the licensor (Metis
//! Avionics) with ML-DSA-65 via [`daf_crypto`]. The service verifies
//! the token **locally and offline** at startup and at defined
//! re-check intervals, and evaluates it into one of three states:
//!
//! * **valid** — full operation;
//! * **expired, inside grace** — full operation, with a loud, logged
//!   warning naming the licence state and the remaining grace;
//! * **grace exhausted** — the service declines to start, with an
//!   error naming the licence state and the renewal path.
//!
//! What this crate deliberately is **not**:
//!
//! * No remote trigger: nothing the licensor can send stops a
//!   service. Enforcement is a function of the token the operator
//!   holds and the clock — nothing else.
//! * No phone-home: verification makes no network calls and reports
//!   nothing anywhere.
//! * No data involvement: enforcement gates *service start* only. It
//!   never reads, moves, encrypts, withholds, or deletes operator
//!   data, and no API in this crate can.
//! * No tamper-proofing claim: theDAF is open code and this check is
//!   part of it. A determined operator can remove the check; the
//!   licence terms (see [`TERMS_TEXT`]) state plainly that the force
//!   of enforcement is contractual and practical (support, updates,
//!   attestation), not a technical lock.
//!
//! The terms clause that describes this behaviour to licensees ships
//! with the code and is exposed verbatim as [`TERMS_TEXT`].

#![forbid(unsafe_code)]
#![deny(warnings)]

pub mod attest;
pub mod enforce;
pub mod error;
pub mod token;

pub use attest::{AttestationError, LicenceAttestation, attest};
pub use enforce::{Enforcement, EnforcementPolicy, LicenceGuard, LicenceState, evaluate, now_unix};
pub use error::LicenceError;
pub use token::{Claims, SignedToken, issue_token, verify_token};

/// The licence-terms clause describing this check, shipped with the
/// code in the same words presented to licensees. Normal print, by
/// design: if any other document disagrees with this clause about
/// what the check does, the clause is the one that describes the
/// software.
pub const TERMS_TEXT: &str = include_str!("../LICENCE-TERMS.md");

/// The token format identifier (versioned; a parser refuses anything
/// else rather than guessing).
pub const TOKEN_FORMAT: &str = "daf-licence-token/v1";

/// The attestation format identifier.
pub const ATTESTATION_FORMAT: &str = "daf-licence-attestation/v1";
