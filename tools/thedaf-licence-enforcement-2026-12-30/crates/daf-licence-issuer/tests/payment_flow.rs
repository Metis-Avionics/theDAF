//! End-to-end payment → issuance tests: a mock Stripe webhook is
//! signed exactly as Stripe signs, processed by the real code path,
//! and the issued token is verified with the real `daf-licence`
//! deployment-side check.

use std::path::PathBuf;

use daf_licence::{EnforcementPolicy, LicenceGuard};
use daf_licence_issuer::{
    IssuanceLedger, Issuer, PaymentError, PaymentService, WebhookOutcome, process_stripe_webhook,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;

const SECRET: &str = "whsec_prototype_test_secret";
const NOW: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "daf-licence-issuer-test-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp root");
    dir
}

fn sign(payload: &[u8], timestamp: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).expect("hmac");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(payload);
    format!(
        "t={timestamp},v1={}",
        hex::encode(mac.finalize().into_bytes())
    )
}

fn checkout_event() -> Vec<u8> {
    serde_json::json!({
        "id": "evt_test_1",
        "type": "checkout.session.completed",
        "data": {
            "object": {
                "id": "cs_test_1",
                "payment_intent": "pi_test_123",
                "customer_email": "buyer@example.example",
                "metadata": {
                    "licensee": "Example Council",
                    "scope": "directus-rs",
                    "term_days": "365",
                    "grace_days": "30"
                }
            }
        }
    })
    .to_string()
    .into_bytes()
}

struct Rig {
    root: PathBuf,
    issuer: Issuer,
    ledger: IssuanceLedger,
    service: PaymentService,
}

fn rig(tag: &str) -> Rig {
    let root = temp_root(tag);
    let issuer = Issuer::generate("metis-licence-prototype-1").expect("issuer");
    let ledger = IssuanceLedger::open(&root.join("issuance-ledger.jsonl")).expect("ledger");
    let service = PaymentService::rooted_at(&root.join("service"));
    Rig {
        root,
        issuer,
        ledger,
        service,
    }
}

#[test]
fn mock_webhook_issues_a_token_that_verifies() {
    let mut rig = rig("issue");
    let payload = checkout_event();
    let header = sign(&payload, NOW);
    let outcome = process_stripe_webhook(
        &rig.service,
        &rig.issuer,
        &mut rig.ledger,
        &payload,
        &header,
        SECRET,
        NOW,
    )
    .expect("process webhook");
    let issued = match outcome {
        WebhookOutcome::Issued(i) => i,
        other => panic!("expected Issued, got {other:?}"),
    };
    assert_eq!(issued.record.payment_id.as_deref(), Some("pi_test_123"));
    assert_eq!(issued.record.channel, "stripe");
    assert_eq!(rig.ledger.entries().len(), 1);

    // The delivered token passes the deployment-side check.
    let vk = rig.issuer.verifying_key().expect("vk");
    let guard = LicenceGuard::from_token(
        &issued.token,
        &vk,
        EnforcementPolicy {
            required_scope: Some("directus-rs".to_string()),
            ..EnforcementPolicy::default()
        },
    )
    .expect("guard");
    assert!(guard.check_at(NOW + 60).is_allowed());

    // And the token was actually delivered to the outbox.
    let delivered = rig
        .service
        .outbox_dir
        .join(format!("{}.token.json", issued.record.licence_id));
    assert!(delivered.exists(), "delivery file exists in the outbox");
    let _ = std::fs::remove_dir_all(&rig.root);
}

#[test]
fn replayed_webhook_does_not_issue_twice() {
    let mut rig = rig("replay");
    let payload = checkout_event();
    let header = sign(&payload, NOW);
    let first = process_stripe_webhook(
        &rig.service,
        &rig.issuer,
        &mut rig.ledger,
        &payload,
        &header,
        SECRET,
        NOW,
    )
    .expect("first delivery");
    let (first_id, first_token) = match first {
        WebhookOutcome::Issued(i) => (i.record.licence_id.clone(), i.token.clone()),
        other => panic!("expected Issued, got {other:?}"),
    };
    let second = process_stripe_webhook(
        &rig.service,
        &rig.issuer,
        &mut rig.ledger,
        &payload,
        &header,
        SECRET,
        NOW,
    )
    .expect("replayed delivery");
    match second {
        WebhookOutcome::Duplicate(i) => {
            assert_eq!(i.record.licence_id, first_id, "same licence returned");
            assert_eq!(i.token, first_token, "the original token is returned");
        }
        other => panic!("expected Duplicate, got {other:?}"),
    }
    assert_eq!(
        rig.ledger.entries().len(),
        1,
        "one payment, one ledger entry, however many webhook deliveries"
    );
    let _ = std::fs::remove_dir_all(&rig.root);
}

#[test]
fn forged_signature_is_refused_before_any_state_is_touched() {
    let mut rig = rig("forged");
    let payload = checkout_event();
    let header = format!("t={NOW},v1={}", "00".repeat(32));
    let err = process_stripe_webhook(
        &rig.service,
        &rig.issuer,
        &mut rig.ledger,
        &payload,
        &header,
        SECRET,
        NOW,
    )
    .expect_err("forged webhook must refuse");
    assert!(matches!(err, PaymentError::BadSignature(_)), "got {err}");
    assert_eq!(rig.ledger.entries().len(), 0);
    let _ = std::fs::remove_dir_all(&rig.root);
}

#[test]
fn paid_but_unissuable_records_an_alert_and_errors() {
    let mut rig = rig("alert");
    // Sabotage the delivery surface: the outbox path is a file, so
    // the service cannot prepare — the payment is genuine, issuance
    // cannot proceed, and that must be recorded, not silent.
    let service_root = rig.root.join("service");
    std::fs::create_dir_all(&service_root).expect("service root");
    std::fs::write(service_root.join("outbox"), b"not a directory").expect("sabotage");
    let payload = checkout_event();
    let header = sign(&payload, NOW);
    let err = process_stripe_webhook(
        &rig.service,
        &rig.issuer,
        &mut rig.ledger,
        &payload,
        &header,
        SECRET,
        NOW,
    )
    .expect_err("unissuable payment must error");
    assert!(matches!(err, PaymentError::IssuanceFailed(_)), "got {err}");
    let failures = std::fs::read_to_string(&rig.service.failures_path)
        .expect("a failure record was written for alerting");
    assert!(
        failures.contains("pi_test_123") && failures.contains("PAID_BUT_UNISSUED"),
        "failure record names the payment and the alert: {failures}"
    );
    let _ = std::fs::remove_dir_all(&rig.root);
}

#[test]
fn manual_issuance_records_a_ledger_entry_without_a_payment() {
    let root = temp_root("manual");
    let issuer = Issuer::generate("metis-licence-prototype-1").expect("issuer");
    let mut ledger = IssuanceLedger::open(&root.join("issuance-ledger.jsonl")).expect("ledger");
    let request = daf_licence_issuer::IssueRequest {
        licensee: "Invoiced Customer".to_string(),
        scope: vec!["directus-rs".to_string()],
        term_days: 90,
        grace_days: 14,
        payment_id: None,
        channel: "manual".to_string(),
        buyer_email: None,
    };
    let issued = issuer.issue(&request, NOW, &mut ledger).expect("issue");
    assert_eq!(issued.record.channel, "manual");
    assert_eq!(issued.record.payment_id, None);
    assert_eq!(issued.token.claims.grace_days, 14);
    let _ = std::fs::remove_dir_all(&root);
}
