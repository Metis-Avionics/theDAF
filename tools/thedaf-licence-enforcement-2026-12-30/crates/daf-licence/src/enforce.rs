//! Enforcement evaluation: verified claims + the clock → a decision.
//!
//! The decision is the whole of enforcement, and it is small on
//! purpose:
//!
//! * valid → run;
//! * expired but inside grace → run, with a loud warning that names
//!   the state and the remaining grace;
//! * not yet valid, grace exhausted, or scope not covered → refuse
//!   to start, with an error that names the licence state and the
//!   renewal path.
//!
//! Nothing here touches the network, the filesystem (beyond the
//! token load in [`LicenceGuard::load`]), or operator data. The
//! decision is a pure function of the token the operator holds and
//! the instant it is evaluated at — which is what makes it testable
//! at arbitrary instants and impossible to trigger remotely.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use daf_crypto::VerifyingKey;

use crate::LicenceError;
use crate::token::{Claims, SignedToken, verify_token};

/// Seconds in a day, for grace arithmetic.
const DAY: i64 = 86_400;

/// The time-state of a verified licence at an instant. Scope is a
/// separate question (see [`Enforcement`]): a licence can be in its
/// valid period and still not cover the service asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenceState {
    /// `now < issued_at`: the licence period has not begun.
    NotYetValid {
        /// The instant the licence becomes valid.
        valid_from_unix: i64,
    },
    /// Inside the licence period.
    Valid {
        /// The instant the licence period ends.
        expires_at_unix: i64,
    },
    /// Past expiry, inside the grace period.
    Grace {
        /// The instant the licence expired.
        expired_at_unix: i64,
        /// The instant grace runs out (service start refused after).
        grace_ends_at_unix: i64,
    },
    /// Past expiry and past grace.
    GraceExhausted {
        /// The instant the licence expired.
        expired_at_unix: i64,
        /// The instant grace ran out.
        grace_ended_at_unix: i64,
    },
}

impl LicenceState {
    /// Stable machine-readable name, used in logs and attestations.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NotYetValid { .. } => "NOT_YET_VALID",
            Self::Valid { .. } => "VALID",
            Self::Grace { .. } => "GRACE",
            Self::GraceExhausted { .. } => "GRACE_EXHAUSTED",
        }
    }

    /// Whether this state permits the service to run (with a warning
    /// in the grace case — see [`Enforcement`]).
    #[must_use]
    pub const fn permits_running(&self) -> bool {
        matches!(self, Self::Valid { .. } | Self::Grace { .. })
    }
}

/// Evaluate the time-state of verified `claims` at `now_unix`.
/// Pure: the same claims and instant always give the same state.
#[must_use]
pub fn evaluate(claims: &Claims, now_unix: i64) -> LicenceState {
    if now_unix < claims.issued_at_unix {
        return LicenceState::NotYetValid {
            valid_from_unix: claims.issued_at_unix,
        };
    }
    if now_unix <= claims.expires_at_unix {
        return LicenceState::Valid {
            expires_at_unix: claims.expires_at_unix,
        };
    }
    let grace_ends = claims.expires_at_unix + i64::from(claims.grace_days) * DAY;
    if now_unix <= grace_ends {
        LicenceState::Grace {
            expired_at_unix: claims.expires_at_unix,
            grace_ends_at_unix: grace_ends,
        }
    } else {
        LicenceState::GraceExhausted {
            expired_at_unix: claims.expires_at_unix,
            grace_ended_at_unix: grace_ends,
        }
    }
}

/// Deployment-side enforcement configuration: what the service
/// requires, and where the operator is told to renew. The renewal
/// path text is part of the refusal error — a refusal that does not
/// say how to fix it is a lockout, not enforcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementPolicy {
    /// The scope identifier this service requires its licence to
    /// cover (e.g. `"directus-rs"`). `None` accepts any scope.
    pub required_scope: Option<String>,
    /// Human-readable renewal path, printed verbatim in grace
    /// warnings and refusal errors.
    pub renewal_path: String,
}

impl Default for EnforcementPolicy {
    fn default() -> Self {
        Self {
            required_scope: None,
            renewal_path: "Renew under your Metis Avionics licence agreement; the licence \
                           terms shipped with this software (LICENCE-TERMS.md) describe \
                           the process."
                .to_string(),
        }
    }
}

/// The enforcement decision for one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Enforcement {
    /// Run, no warning.
    Allow {
        /// The state that allowed running.
        state: LicenceState,
    },
    /// Run, with this warning surfaced loudly to the operator
    /// (log + console, per the licence terms).
    AllowWithWarning {
        /// The state that allowed running.
        state: LicenceState,
        /// The warning text.
        warning: String,
    },
    /// Do not start. `reason` names the licence state and the
    /// renewal path.
    Refuse {
        /// The state that refused, when claims were verified far
        /// enough to evaluate one.
        state: Option<LicenceState>,
        /// The refusal text.
        reason: String,
    },
}

impl Enforcement {
    /// Whether the service may run under this decision.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. } | Self::AllowWithWarning { .. })
    }

    /// The state behind the decision, if one was evaluated.
    #[must_use]
    pub const fn state(&self) -> Option<LicenceState> {
        match self {
            Self::Allow { state } | Self::AllowWithWarning { state, .. } => Some(*state),
            Self::Refuse { state, .. } => *state,
        }
    }
}

/// Decide from verified claims: scope first (a licence that does not
/// cover this service is not this service's licence at any date),
/// then the time-state.
fn decide(claims: &Claims, now_unix: i64, policy: &EnforcementPolicy) -> Enforcement {
    if let Some(required) = &policy.required_scope
        && !claims.covers(required)
    {
        return Enforcement::Refuse {
            state: None,
            reason: format!(
                "licence {} (licensee {}) does not cover this service: its scope is \
                 [{}] and this service requires \"{required}\". {}",
                claims.licence_id,
                claims.licensee,
                claims.scope.join(", "),
                policy.renewal_path
            ),
        };
    }
    let state = evaluate(claims, now_unix);
    match state {
        LicenceState::Valid { .. } => Enforcement::Allow { state },
        LicenceState::Grace {
            expired_at_unix,
            grace_ends_at_unix,
        } => {
            let days_left = (grace_ends_at_unix - now_unix).div_euclid(DAY);
            Enforcement::AllowWithWarning {
                state,
                warning: format!(
                    "LICENCE WARNING: licence {} (licensee {}) expired at unix {expired_at_unix} \
                     and is in its grace period; {days_left} day(s) of grace remain \
                     (grace ends at unix {grace_ends_at_unix}), after which this service \
                     will decline to start. {}",
                    claims.licence_id, claims.licensee, policy.renewal_path
                ),
            }
        }
        LicenceState::NotYetValid { valid_from_unix } => Enforcement::Refuse {
            state: Some(state),
            reason: format!(
                "licence {} (licensee {}) is not yet valid: its period begins at unix \
                 {valid_from_unix}. Check the system clock; if the clock is right, this \
                 token was issued for a future term. {}",
                claims.licence_id, claims.licensee, policy.renewal_path
            ),
        },
        LicenceState::GraceExhausted {
            expired_at_unix,
            grace_ended_at_unix,
        } => Enforcement::Refuse {
            state: Some(state),
            reason: format!(
                "licence {} (licensee {}) expired at unix {expired_at_unix} and its grace \
                 period ended at unix {grace_ended_at_unix}; this service declines to \
                 start on an exhausted licence. Your data is unaffected and remains \
                 readable and exportable. {}",
                claims.licence_id, claims.licensee, policy.renewal_path
            ),
        },
    }
}

/// A loaded, verified licence plus the policy it is checked against:
/// the object a service holds and re-checks at its defined interval.
///
/// The guard stores the token's claims, not a cached decision —
/// every [`Self::check_at`] re-evaluates against the instant given,
/// so a service that starts inside grace is refused at the first
/// re-check after grace runs out, exactly as the terms state.
#[derive(Debug, Clone)]
pub struct LicenceGuard {
    claims: Claims,
    policy: EnforcementPolicy,
}

impl LicenceGuard {
    /// Load a token file and verify it against the trusted licensor
    /// key. Any load or verification failure is an error here (the
    /// caller turns it into a refusal); a guard only exists for a
    /// token whose claims are the licensor's genuine statement.
    ///
    /// # Errors
    /// Propagates [`SignedToken::load`] and
    /// [`crate::token::verify_token`] failures.
    pub fn load(
        path: &Path,
        trusted: &VerifyingKey,
        policy: EnforcementPolicy,
    ) -> Result<Self, LicenceError> {
        let token = SignedToken::load(path)?;
        Self::from_token(&token, trusted, policy)
    }

    /// Build a guard from an already-parsed token, verifying it.
    ///
    /// # Errors
    /// Propagates [`crate::token::verify_token`] failures.
    pub fn from_token(
        token: &SignedToken,
        trusted: &VerifyingKey,
        policy: EnforcementPolicy,
    ) -> Result<Self, LicenceError> {
        let claims = verify_token(token, trusted)?.clone();
        Ok(Self { claims, policy })
    }

    /// The verified claims this guard enforces.
    #[must_use]
    pub fn claims(&self) -> &Claims {
        &self.claims
    }

    /// The enforcement decision at an explicit instant (the testable
    /// form; services call [`Self::check_now`]).
    #[must_use]
    pub fn check_at(&self, now_unix: i64) -> Enforcement {
        decide(&self.claims, now_unix, &self.policy)
    }

    /// The enforcement decision at the current system time.
    #[must_use]
    pub fn check_now(&self) -> Enforcement {
        self.check_at(now_unix())
    }
}

/// Current Unix time in seconds. A clock set before the epoch reads
/// as 0, which evaluates every real licence as not-yet-valid — a
/// refusal, never an allow (fail closed on a broken clock).
#[must_use]
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::issue_token;
    use daf_crypto::{SignatureAlgorithm, SigningKeypair};

    const ISSUED: i64 = 1_767_225_600; // 2026-01-01
    const EXPIRES: i64 = 1_798_761_600; // 2027-01-01
    const GRACE_DAYS: u32 = 30;

    fn claims() -> Claims {
        Claims {
            licence_id: "lic-test-0001".to_string(),
            licensee: "Example Council".to_string(),
            scope: vec!["directus-rs".to_string()],
            issuer_key_id: "metis-licence-prototype-1".to_string(),
            issued_at_unix: ISSUED,
            expires_at_unix: EXPIRES,
            grace_days: GRACE_DAYS,
        }
    }

    fn guard(policy: EnforcementPolicy) -> LicenceGuard {
        let kp = SigningKeypair::generate(SignatureAlgorithm::MlDsa65).expect("kp");
        let token = issue_token(&kp, &claims()).expect("issue");
        LicenceGuard::from_token(&token, &kp.verifying_key().expect("vk"), policy).expect("guard")
    }

    #[test]
    fn valid_licence_allows() {
        let g = guard(EnforcementPolicy::default());
        let d = g.check_at(ISSUED + 1_000);
        assert!(matches!(d, Enforcement::Allow { .. }), "got {d:?}");
        assert!(d.is_allowed());
    }

    #[test]
    fn grace_allows_with_a_loud_named_warning() {
        let g = guard(EnforcementPolicy::default());
        let d = g.check_at(EXPIRES + 10 * DAY);
        match &d {
            Enforcement::AllowWithWarning { warning, .. } => {
                assert!(
                    warning.contains("lic-test-0001"),
                    "warning names the licence: {warning}"
                );
                assert!(
                    warning.contains("grace"),
                    "warning names the state: {warning}"
                );
            }
            other => panic!("expected AllowWithWarning, got {other:?}"),
        }
    }

    #[test]
    fn grace_exhausted_refuses_and_names_the_renewal_path() {
        let g = guard(EnforcementPolicy::default());
        let d = g.check_at(EXPIRES + i64::from(GRACE_DAYS) * DAY + 1);
        match &d {
            Enforcement::Refuse { reason, state } => {
                assert_eq!(state.map(|s| s.name()), Some("GRACE_EXHAUSTED"));
                assert!(reason.contains("Renew"), "reason names renewal: {reason}");
                assert!(
                    reason.contains("data is unaffected"),
                    "reason protects data: {reason}"
                );
            }
            other => panic!("expected Refuse, got {other:?}"),
        }
        assert!(!d.is_allowed());
    }

    #[test]
    fn not_yet_valid_refuses() {
        let g = guard(EnforcementPolicy::default());
        let d = g.check_at(ISSUED - 1);
        assert!(matches!(d, Enforcement::Refuse { .. }), "got {d:?}");
    }

    #[test]
    fn scope_not_covered_refuses_even_inside_the_period() {
        let policy = EnforcementPolicy {
            required_scope: Some("mitred".to_string()),
            ..EnforcementPolicy::default()
        };
        let g = guard(policy);
        let d = g.check_at(ISSUED + 1_000);
        match &d {
            Enforcement::Refuse { reason, .. } => {
                assert!(reason.contains("does not cover"), "got: {reason}");
            }
            other => panic!("expected Refuse, got {other:?}"),
        }
    }

    #[test]
    fn state_boundaries_are_exact() {
        let c = claims();
        assert_eq!(evaluate(&c, EXPIRES).name(), "VALID");
        assert_eq!(evaluate(&c, EXPIRES + 1).name(), "GRACE");
        assert_eq!(
            evaluate(&c, EXPIRES + i64::from(GRACE_DAYS) * DAY).name(),
            "GRACE"
        );
        assert_eq!(
            evaluate(&c, EXPIRES + i64::from(GRACE_DAYS) * DAY + 1).name(),
            "GRACE_EXHAUSTED"
        );
    }
}
