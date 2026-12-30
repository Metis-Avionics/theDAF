//! Payment-triggered issuance.
//!
//! The flow, for the Stripe rail:
//!
//! 1. A webhook arrives. Its `Stripe-Signature` header is verified
//!    (HMAC-SHA256 over `timestamp.payload`, timestamp inside a
//!    tolerance window) *before* anything in the payload is trusted.
//! 2. The event's payment id becomes the issuance idempotency key.
//! 3. The issuance service issues through
//!    [`crate::issue_idempotent`]: a first delivery of the webhook
//!    issues and delivers a token; a replay returns the original
//!    token and writes no new ledger entry.
//! 4. If the payment is verified but issuance fails, the failure is
//!    recorded in the failures log and returned as an error — the
//!    webhook endpoint answers non-2xx so Stripe retries, and the
//!    failure record is the alert a human (or a pager) acts on. A
//!    paid-but-unissued licence is never a silent state.
//!
//! The licence terms the buyer gets are carried in the payment
//! object's metadata (`licensee`, `scope`, `term_days`,
//! `grace_days`), which is set when *we* create the checkout — the
//! webhook never takes terms from buyer-controlled input. In
//! production the same core maps Stripe price ids to terms
//! server-side instead; the metadata path is the prototype's
//! equivalent and is labelled as such.
//!
//! The x402 rail (Leo's 2026-12-27 directive: metered agent/API
//! revenue beside card sales) reaches the same core: an x402
//! payment proof, once verified by the x402 seller-side machinery,
//! yields a payment id, and issuance from that point is identical —
//! payment id as idempotency key, ledger entry bound to it, token
//! delivered to the buyer. Only the proof-verification front end
//! differs; it is design-level in this prototype (see the pack
//! README), because the x402 machinery itself is prototype-scope in
//! the estate and payment never buys scope, verdict, or terms
//! beyond the product purchased.

use std::path::{Path, PathBuf};

use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::Sha256;

use crate::{IssuanceLedger, IssueRequest, IssuedLicence, Issuer, issue_idempotent};

type HmacSha256 = Hmac<Sha256>;

/// Webhook timestamp tolerance, in seconds (Stripe's own default
/// recommendation is 5 minutes).
pub const SIGNATURE_TOLERANCE_SECS: i64 = 300;

/// Why a payment event could not be turned into a licence.
#[derive(Debug, thiserror::Error)]
pub enum PaymentError {
    /// The webhook signature did not verify: the event is not
    /// trusted at all.
    #[error("webhook signature verification failed: {0}")]
    BadSignature(String),
    /// The webhook timestamp is outside the tolerance window
    /// (possible replay of an old, genuinely-signed event).
    #[error("webhook timestamp {timestamp} is outside the {tolerance}s tolerance window")]
    StaleTimestamp {
        /// The event's claimed timestamp.
        timestamp: i64,
        /// The tolerated window.
        tolerance: i64,
    },
    /// The payload is not a well-formed event.
    #[error("payment event is malformed: {0}")]
    MalformedEvent(String),
    /// The payment object lacks the metadata issuance needs. The
    /// payment may well have succeeded — this is the
    /// paid-but-not-issuable state, surfaced loudly.
    #[error("payment event is missing issuance metadata: {0}")]
    MissingMetadata(String),
    /// The payment verified but issuance failed. Recorded in the
    /// failures log before this error is returned.
    #[error("payment verified but issuance failed: {0}")]
    IssuanceFailed(String),
}

/// What processing a webhook did.
#[derive(Debug)]
pub enum WebhookOutcome {
    /// A new licence was issued and delivered to the outbox.
    Issued(IssuedLicence),
    /// This payment was already issued against (webhook replay or
    /// duplicate delivery): the original licence, unchanged.
    Duplicate(IssuedLicence),
    /// A genuine event of a type issuance does not act on.
    Ignored {
        /// The Stripe event type.
        event_type: String,
    },
}

/// The issuance service's working state: where tokens are stored,
/// where deliveries land, and where issuance failures are recorded
/// for alerting.
#[derive(Debug, Clone)]
pub struct PaymentService {
    /// Directory holding issued token files, by licence id.
    pub token_store_dir: PathBuf,
    /// Directory deliveries are written to (the prototype's
    /// stand-in for email/download delivery).
    pub outbox_dir: PathBuf,
    /// JSONL file issuance failures are appended to.
    pub failures_path: PathBuf,
}

impl PaymentService {
    /// A service rooted at `root`: `tokens/`, `outbox/`,
    /// `issuance-failures.jsonl`.
    #[must_use]
    pub fn rooted_at(root: &Path) -> Self {
        Self {
            token_store_dir: root.join("tokens"),
            outbox_dir: root.join("outbox"),
            failures_path: root.join("issuance-failures.jsonl"),
        }
    }

    /// Create the service's directories.
    ///
    /// # Errors
    /// Returns [`PaymentError::IssuanceFailed`] if a directory
    /// cannot be created.
    pub fn prepare(&self) -> Result<(), PaymentError> {
        for dir in [&self.token_store_dir, &self.outbox_dir] {
            std::fs::create_dir_all(dir)
                .map_err(|e| PaymentError::IssuanceFailed(format!("{}: {e}", dir.display())))?;
        }
        Ok(())
    }

    /// Record an issuance failure for alerting, then return it as
    /// the error it is. The record is the alert: in production this
    /// file is what monitoring tails (and the webhook's non-2xx
    /// answer makes Stripe retry meanwhile).
    fn record_failure(
        &self,
        payment_id: &str,
        event_id: &str,
        now_unix: i64,
        error: &str,
    ) -> PaymentError {
        #[derive(Serialize)]
        struct Failure<'a> {
            payment_id: &'a str,
            event_id: &'a str,
            at_unix: i64,
            error: &'a str,
            alert: &'a str,
        }
        let record = Failure {
            payment_id,
            event_id,
            at_unix: now_unix,
            error,
            alert: "PAID_BUT_UNISSUED: retry issuance for this payment id; do not re-charge",
        };
        if let Ok(line) = serde_json::to_string(&record) {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.failures_path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
        PaymentError::IssuanceFailed(error.to_string())
    }
}

/// Verify a Stripe `Stripe-Signature` header over `payload`.
///
/// Implements Stripe's scheme: the header carries `t=<unix>` and
/// one or more `v1=<hex>` HMAC-SHA256 signatures of
/// `"<t>.<payload>"` under the endpoint secret; any matching `v1`
/// accepts. The comparison is constant-time (the `hmac` crate's
/// verifier). Returns the verified timestamp.
///
/// # Errors
/// Returns [`PaymentError::BadSignature`] for a malformed header or
/// a non-matching signature, [`PaymentError::StaleTimestamp`] when
/// the (genuinely signed) timestamp is outside tolerance.
pub fn verify_stripe_signature(
    payload: &[u8],
    header: &str,
    secret: &str,
    now_unix: i64,
    tolerance_secs: i64,
) -> Result<i64, PaymentError> {
    let mut timestamp: Option<i64> = None;
    let mut signatures: Vec<&str> = Vec::new();
    for part in header.split(',') {
        let part = part.trim();
        if let Some(t) = part.strip_prefix("t=") {
            timestamp = t
                .parse::<i64>()
                .map_err(|_| PaymentError::BadSignature(format!("bad timestamp {t:?}")))
                .ok();
        } else if let Some(v) = part.strip_prefix("v1=") {
            signatures.push(v);
        }
    }
    let timestamp = timestamp
        .ok_or_else(|| PaymentError::BadSignature("header carries no timestamp".to_string()))?;
    if signatures.is_empty() {
        return Err(PaymentError::BadSignature(
            "header carries no v1 signature".to_string(),
        ));
    }
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| PaymentError::BadSignature(e.to_string()))?;
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(payload);
    let matched = signatures.iter().any(|candidate| {
        // verify_slice consumes the MAC, so each candidate gets a
        // fresh clone of the same keyed state; the comparison inside
        // is constant-time.
        hex::decode(candidate).is_ok_and(|bytes| mac.clone().verify_slice(&bytes).is_ok())
    });
    if !matched {
        return Err(PaymentError::BadSignature(
            "no v1 signature matches the payload".to_string(),
        ));
    }
    if (now_unix - timestamp).abs() > tolerance_secs {
        return Err(PaymentError::StaleTimestamp {
            timestamp,
            tolerance: tolerance_secs,
        });
    }
    Ok(timestamp)
}

/// The issuance-relevant fields of a payment object.
struct PaymentFields {
    payment_id: String,
    request: IssueRequest,
}

/// Extract issuance fields from a verified event object. The
/// payment id is the checkout session's `payment_intent` when
/// present (that is the payment), else the object id itself.
fn extract_fields(object: &serde_json::Value) -> Result<PaymentFields, PaymentError> {
    let metadata = object
        .get("metadata")
        .ok_or_else(|| PaymentError::MissingMetadata("no metadata object".to_string()))?;
    let get = |key: &str| -> Result<String, PaymentError> {
        metadata
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| PaymentError::MissingMetadata(format!("metadata.{key}")))
    };
    let licensee = get("licensee")?;
    let scope: Vec<String> = get("scope")?
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if scope.is_empty() {
        return Err(PaymentError::MissingMetadata(
            "metadata.scope names no product".to_string(),
        ));
    }
    let term_days: i64 = get("term_days")?
        .parse()
        .map_err(|_| PaymentError::MissingMetadata("metadata.term_days is not a number".into()))?;
    let grace_days: u32 = get("grace_days")?
        .parse()
        .map_err(|_| PaymentError::MissingMetadata("metadata.grace_days is not a number".into()))?;
    let payment_id = object
        .get("payment_intent")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            object
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .ok_or_else(|| PaymentError::MalformedEvent("payment object has no id".to_string()))?;
    let buyer_email = object
        .get("customer_email")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            object
                .pointer("/customer_details/email")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        });
    Ok(PaymentFields {
        request: IssueRequest {
            licensee,
            scope,
            term_days,
            grace_days,
            payment_id: Some(payment_id.clone()),
            channel: "stripe".to_string(),
            buyer_email,
        },
        payment_id,
    })
}

/// Process one Stripe webhook delivery end to end: verify, extract,
/// issue idempotently, deliver to the outbox.
///
/// # Errors
/// Signature and staleness failures return before any state is
/// touched. Issuance failures after a verified payment are recorded
/// in the service's failures log and returned as
/// [`PaymentError::IssuanceFailed`].
pub fn process_stripe_webhook(
    service: &PaymentService,
    issuer: &Issuer,
    ledger: &mut IssuanceLedger,
    payload: &[u8],
    signature_header: &str,
    webhook_secret: &str,
    now_unix: i64,
) -> Result<WebhookOutcome, PaymentError> {
    verify_stripe_signature(
        payload,
        signature_header,
        webhook_secret,
        now_unix,
        SIGNATURE_TOLERANCE_SECS,
    )?;
    let event: serde_json::Value =
        serde_json::from_slice(payload).map_err(|e| PaymentError::MalformedEvent(e.to_string()))?;
    let event_id = event
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let event_type = event
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    if event_type != "checkout.session.completed" && event_type != "payment_intent.succeeded" {
        return Ok(WebhookOutcome::Ignored { event_type });
    }
    let object = event
        .pointer("/data/object")
        .ok_or_else(|| PaymentError::MalformedEvent("event has no data.object".to_string()))?;
    let fields = extract_fields(object)?;
    if let Err(e) = service.prepare() {
        return Err(service.record_failure(
            &fields.payment_id,
            &event_id,
            now_unix,
            &e.to_string(),
        ));
    }
    let (issued, was_duplicate) = issue_idempotent(
        issuer,
        &fields.request,
        now_unix,
        ledger,
        &service.token_store_dir,
    )
    .map_err(|e| service.record_failure(&fields.payment_id, &event_id, now_unix, &e.to_string()))?;

    if !was_duplicate {
        // Deliver: token + delivery note into the outbox. In
        // production this is the email/download step; the outbox is
        // the prototype's delivery surface, and a delivery failure
        // is an issuance failure (the buyer has paid).
        let token_path = service
            .outbox_dir
            .join(format!("{}.token.json", issued.record.licence_id));
        let note_path = service
            .outbox_dir
            .join(format!("{}.delivery.json", issued.record.licence_id));
        let delivery = serde_json::json!({
            "licence_id": issued.record.licence_id,
            "licensee": issued.record.licensee,
            "buyer_email": fields.request.buyer_email,
            "payment_id": fields.payment_id,
            "delivered_via": "outbox (prototype delivery surface; production: email/download)",
            "at_unix": now_unix,
        });
        let write = std::fs::write(
            &token_path,
            issued.token.to_json().map_err(|e| {
                service.record_failure(&fields.payment_id, &event_id, now_unix, &e.to_string())
            })?,
        )
        .and_then(|()| {
            std::fs::write(
                &note_path,
                serde_json::to_string_pretty(&delivery).unwrap_or_default(),
            )
        });
        if let Err(e) = write {
            return Err(service.record_failure(
                &fields.payment_id,
                &event_id,
                now_unix,
                &format!("delivery write failed: {e}"),
            ));
        }
        return Ok(WebhookOutcome::Issued(issued));
    }
    Ok(WebhookOutcome::Duplicate(issued))
}
