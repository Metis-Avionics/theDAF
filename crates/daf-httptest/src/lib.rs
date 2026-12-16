//! daf-httptest — the findings-v1 lane's in-process harness for the
//! [`daf_http`] TLS edge: it boots the edge on a reserved loopback address of
//! record, serves the façade's recorded routes plus the scanner surface, and
//! owns the security lane's `mitred.findings/v1` emission seam (ZAP / Nuclei /
//! sqlmap tool outputs → typed findings rows; schema-validated with a
//! byte-faithful copy of mitred's committed schema).
//!
//! Layering (the collision guard, stated where it is load-bearing): this is a
//! HARNESS crate. It consumes the public exports of `daf-http` and
//! `daf-crypto` only — the POT-RATCHET lane edits those sources, so this lane
//! deliberately keeps every scanner-shaped fixture on this side of the seam. A
//! missing public export is recorded as an escalation, never patched here by
//! editing the edge sources.
//!
//! What boots (one process, two doors):
//!   * the **edge door** (<https://127.0.0.1:8059>) — the recorded scan
//!     surface: TLS 1.3-only, hybrid `X25519MLKEM768` KX first, classical
//!     ECDSA P-256 dev cert slot, HSTS, ALPN `daf/http/1`-placeholder shape.
//!   * the **fabric door** (<https://127.0.0.1:8069>) — the internal mTLS
//!     recipe: ML-DSA-65 identity from daf-crypto's internal CA, client
//!     certificates REQUIRED (proven by the crate battery; browser-based
//!     scanners do not scan it and the honest scan rows say so).
//!
//! The reserved loopback addresses of record are `127.0.0.1:8059` (edge) and
//! `127.0.0.1:8069` (fabric door) — throwaway per boot, shared with nothing.
//!
//! Power-of-Ten posture (crypto-adjacent code): zero `unwrap`, zero `expect`,
//! typed refusals everywhere; rendered route bodies stay clock-free (the
//! two-run determinism posture of the mitred-serve wave); the only clock reads
//! are boot metadata and `generated_at` emission instants.

pub mod boot;
pub mod emit;
pub mod findings;
pub mod probe;
pub mod provision;
pub mod surface;
pub mod validate;

/// The reserved loopback edge address of record (HTTPS, the scanned door).
pub const EDGE_ADDRESS_OF_RECORD: &str = "127.0.0.1:8059";
/// The reserved loopback fabric-door address of record (internal mTLS).
pub const FABRIC_ADDRESS_OF_RECORD: &str = "127.0.0.1:8069";

/// The `https://` origin of the edge door (the scan-target URL of record).
pub const EDGE_URL_OF_RECORD: &str = "https://127.0.0.1:8059";

/// The byte-faithful schema copy's provenance citation (sha256 of the source
/// file at copy time, 2026-12-16). See `.scanning/findings-schema.json`.
pub const FINDINGS_SCHEMA_PROVENANCE: &str = "copied byte-faithful from mitred fixtures: /home/mint/Downloads/mitred/.scanning/\
     findings-schema.json (commit of record 2026-12-15), sha256 \
     2984ad563219077abd40adadb85705ffb0f0248e15f1e2630bc37a556f4ad606; identical to \
     directus-rs@.scanning (the producer contract the schema text itself names).";

/// Harness failures. Loud and typed: a boot refusal, a malformed tool
/// artifact, or a grammar violation is an error value, never a panic.
#[derive(Debug, thiserror::Error)]
pub enum HttptestError {
    /// TLS provisioning refused a cert/key or identity shape.
    #[error("tls provisioning: {0}")]
    Tls(String),
    /// A boot parameter is out of contract (port in use, empty argument…).
    #[error("boot: {0}")]
    Boot(&'static str),
    /// filesystem persistence of the boot state or material failed.
    #[error("persist: {0}")]
    Persist(String),
    /// A raw tool artifact could not be parsed for emission.
    #[error("emit: {0}")]
    Emit(String),
    /// An emitted or validating file violated the findings contract.
    #[error("findings: {0}")]
    Findings(String),
    /// I/O the harness could not recover from (bound, read, write).
    #[error("io: {0}")]
    Io(String),
}

impl From<std::io::Error> for HttptestError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<serde_json::Error> for HttptestError {
    fn from(err: serde_json::Error) -> Self {
        Self::Emit(err.to_string())
    }
}

impl From<daf_crypto::IdentityError> for HttptestError {
    fn from(err: daf_crypto::IdentityError) -> Self {
        Self::Tls(err.to_string())
    }
}

impl From<daf_http::tls::TlsError> for HttptestError {
    fn from(err: daf_http::tls::TlsError) -> Self {
        Self::Tls(err.to_string())
    }
}

/// The UTC `YYYY-MM-DDTHH:MM:SSZ` instant — the only clock format this lane
/// emits (the schema's `generated_at` pattern). Rendered route bodies stay
/// clock-free; this is for boot state and emission envelopes only. jiff is
/// the workspace time authority; the read rounds to the second and displays
/// as RFC 3339 with the trailing `Z` (zone-independent by construction).
#[must_use]
pub fn now_rfc3339z() -> String {
    let rounded = jiff::Timestamp::now().round(jiff::Unit::Second);
    let rendered = match rounded {
        Ok(stamped) => stamped.to_string(),
        Err(_rounding) => "1970-01-01T00:00:00Z".to_string(),
    };
    debug_assert!(
        rendered.len() == 20 && rendered.ends_with('Z'),
        "generated_at format matches the schema pattern"
    );
    rendered
}
