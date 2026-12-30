//! `daf-licence-issuer` CLI: the licensor's hand tools.
//!
//! Subcommands:
//!
//! * `keygen` — generate a PROTOTYPE licensor keypair and write the
//!   private key (PKCS#8) and public key record to files. Production
//!   keys belong in the custody seam (OS keyring / HSM); this
//!   subcommand exists so the prototype can run end to end, and it
//!   labels its output as a prototype key every time.
//! * `issue` — issue a licence manually (the offline / invoiced
//!   path), recording it in the issuance ledger.
//! * `webhook` — process one Stripe webhook payload from a file,
//!   with its `Stripe-Signature` header: the automated
//!   payment → issuance path, exercised end to end without a live
//!   endpoint. A production deployment wraps the same library call
//!   in its HTTPS endpoint.
//! * `dev-sign-webhook` — TEST TOOLING ONLY: compute a Stripe
//!   signature header for a payload file, so demos and tests can
//!   fabricate a correctly signed mock event. Never part of a real
//!   deployment.
//! * `verify` — verify a token file against a licensor public key
//!   and print its enforcement state (the deployment-side check,
//!   via `daf-licence`).
//! * `ledger` — print the issuance ledger and its chain status.
//!
//! Exit codes: 0 success; 2 usage; 3 verification/enforcement
//! refusal; 4 issuance failure after a verified payment (the
//! paid-but-unissued alert state).

#![forbid(unsafe_code)]
#![deny(warnings)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use daf_licence_issuer::{
    IssuanceLedger, IssueRequest, Issuer, PaymentService, WebhookOutcome, process_stripe_webhook,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        usage();
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    match command {
        "keygen" => cmd_keygen(rest),
        "issue" => cmd_issue(rest),
        "webhook" => cmd_webhook(rest),
        "dev-sign-webhook" => cmd_dev_sign(rest),
        "verify" => cmd_verify(rest),
        "ledger" => cmd_ledger(rest),
        _ => {
            eprintln!("unknown subcommand: {command}");
            usage();
            ExitCode::from(2)
        }
    }
}

fn usage() {
    eprintln!(
        "usage:\n  daf-licence-issuer keygen --key-id ID --out KEY.pkcs8 --pub-out KEY.pub.json\n  daf-licence-issuer issue --key KEY.pkcs8 --key-id ID --ledger LEDGER.jsonl --token-dir DIR --licensee NAME --scope a,b --term-days N --grace-days N [--payment-id ID] [--channel manual] --out TOKEN.json\n  daf-licence-issuer webhook --key KEY.pkcs8 --key-id ID --ledger LEDGER.jsonl --service-dir DIR --secret whsec_... --payload EVENT.json --signature 't=...,v1=...'\n  daf-licence-issuer dev-sign-webhook --secret whsec_... --payload EVENT.json [--timestamp UNIX]\n  daf-licence-issuer verify --token TOKEN.json --pubkey KEY.pub.json\n  daf-licence-issuer ledger --ledger LEDGER.jsonl"
    );
}

/// Minimal `--name value` flag reader.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}

fn require<'a>(args: &'a [String], name: &str) -> Result<&'a str, ExitCode> {
    flag(args, name).ok_or_else(|| {
        eprintln!("missing required flag {name}");
        ExitCode::from(2)
    })
}

fn load_issuer(args: &[String]) -> Result<Issuer, ExitCode> {
    let key_path = require(args, "--key")?;
    let key_id = require(args, "--key-id")?;
    let bytes = std::fs::read(key_path).map_err(|e| {
        eprintln!("cannot read key file {key_path}: {e}");
        ExitCode::from(2)
    })?;
    Issuer::from_pkcs8_v1(key_id, &bytes).map_err(|e| {
        eprintln!("cannot load licensor key: {e}");
        ExitCode::from(3)
    })
}

fn cmd_keygen(args: &[String]) -> ExitCode {
    let key_id = match require(args, "--key-id") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let out = match require(args, "--out") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let pub_out = match require(args, "--pub-out") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let issuer = match Issuer::generate(key_id) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("keygen failed: {e}");
            return ExitCode::from(3);
        }
    };
    let pkcs8 = match issuer.to_pkcs8_v1() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("keygen failed: {e}");
            return ExitCode::from(3);
        }
    };
    if let Err(e) = std::fs::write(out, &pkcs8) {
        eprintln!("cannot write key file {out}: {e}");
        return ExitCode::from(2);
    }
    let vk = match issuer.verifying_key() {
        Ok(k) => k,
        Err(e) => {
            eprintln!("keygen failed: {e}");
            return ExitCode::from(3);
        }
    };
    let record = serde_json::json!({
        "key_id": key_id,
        "algorithm": "ML-DSA-65",
        "public_key_hex": hex::encode(vk.public_key_bytes()),
        "fingerprint": vk.fingerprint(),
        "custody": "PROTOTYPE KEY — file custody for prototype use only; production licensor keys belong in the OS keyring / HSM custody seam",
    });
    if let Err(e) = std::fs::write(
        pub_out,
        serde_json::to_string_pretty(&record).unwrap_or_default(),
    ) {
        eprintln!("cannot write public key file {pub_out}: {e}");
        return ExitCode::from(2);
    }
    println!(
        "PROTOTYPE licensor key generated: key_id={key_id} fingerprint={}",
        vk.fingerprint()
    );
    println!("private key (PKCS#8) written to {out} — treat as a secret");
    println!("public key record written to {pub_out}");
    ExitCode::SUCCESS
}

fn cmd_issue(args: &[String]) -> ExitCode {
    let issuer = match load_issuer(args) {
        Ok(i) => i,
        Err(code) => return code,
    };
    let ledger_path = match require(args, "--ledger") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let token_dir = match require(args, "--token-dir") {
        Ok(v) => PathBuf::from(v),
        Err(code) => return code,
    };
    let out = match require(args, "--out") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let licensee = match require(args, "--licensee") {
        Ok(v) => v.to_string(),
        Err(code) => return code,
    };
    let scope: Vec<String> = match require(args, "--scope") {
        Ok(v) => v.split(',').map(|s| s.trim().to_string()).collect(),
        Err(code) => return code,
    };
    let term_days: i64 = match require(args, "--term-days").and_then(|v| {
        v.parse().map_err(|_| {
            eprintln!("--term-days must be a number");
            ExitCode::from(2)
        })
    }) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let grace_days: u32 = match require(args, "--grace-days").and_then(|v| {
        v.parse().map_err(|_| {
            eprintln!("--grace-days must be a number");
            ExitCode::from(2)
        })
    }) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let request = IssueRequest {
        licensee,
        scope,
        term_days,
        grace_days,
        payment_id: flag(args, "--payment-id").map(str::to_string),
        channel: flag(args, "--channel").unwrap_or("manual").to_string(),
        buyer_email: flag(args, "--buyer-email").map(str::to_string),
    };
    if let Err(e) = std::fs::create_dir_all(&token_dir) {
        eprintln!("cannot create token dir {}: {e}", token_dir.display());
        return ExitCode::from(2);
    }
    let mut ledger = match IssuanceLedger::open(Path::new(ledger_path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("issuance ledger refused: {e}");
            return ExitCode::from(3);
        }
    };
    let now = daf_licence::now_unix();
    match daf_licence_issuer::issue_idempotent(&issuer, &request, now, &mut ledger, &token_dir) {
        Ok((issued, was_duplicate)) => {
            if let Err(e) = std::fs::write(out, issued.token.to_json().unwrap_or_default()) {
                eprintln!("cannot write token {out}: {e}");
                return ExitCode::from(2);
            }
            if was_duplicate {
                println!(
                    "payment {} was already issued against: returning the original licence {}",
                    request.payment_id.as_deref().unwrap_or(""),
                    issued.record.licence_id
                );
            } else {
                println!(
                    "issued licence {} to {} (expires unix {}), ledger entry #{} hash {}",
                    issued.record.licence_id,
                    issued.record.licensee,
                    issued.record.expires_at_unix,
                    issued.record.seq,
                    issued.record.entry_hash
                );
            }
            println!("token written to {out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("issuance failed: {e}");
            ExitCode::from(4)
        }
    }
}

fn cmd_webhook(args: &[String]) -> ExitCode {
    let issuer = match load_issuer(args) {
        Ok(i) => i,
        Err(code) => return code,
    };
    let ledger_path = match require(args, "--ledger") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let service_dir = match require(args, "--service-dir") {
        Ok(v) => PathBuf::from(v),
        Err(code) => return code,
    };
    let secret = match require(args, "--secret") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let payload_path = match require(args, "--payload") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let signature = match require(args, "--signature") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let payload = match std::fs::read(payload_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cannot read payload {payload_path}: {e}");
            return ExitCode::from(2);
        }
    };
    let mut ledger = match IssuanceLedger::open(Path::new(ledger_path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("issuance ledger refused: {e}");
            return ExitCode::from(3);
        }
    };
    let service = PaymentService::rooted_at(&service_dir);
    let now = daf_licence::now_unix();
    match process_stripe_webhook(
        &service,
        &issuer,
        &mut ledger,
        &payload,
        signature,
        secret,
        now,
    ) {
        Ok(WebhookOutcome::Issued(issued)) => {
            println!(
                "payment verified; licence {} issued to {} and delivered to the outbox (ledger entry #{})",
                issued.record.licence_id, issued.record.licensee, issued.record.seq
            );
            ExitCode::SUCCESS
        }
        Ok(WebhookOutcome::Duplicate(issued)) => {
            println!(
                "webhook replay: payment already issued against; original licence {} stands, no new issuance",
                issued.record.licence_id
            );
            ExitCode::SUCCESS
        }
        Ok(WebhookOutcome::Ignored { event_type }) => {
            println!("event type {event_type} is not an issuance trigger; ignored");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("webhook processing failed: {e}");
            // A verified payment that failed issuance is the alert
            // state (exit 4); a signature failure is a refusal (3).
            if matches!(e, daf_licence_issuer::PaymentError::IssuanceFailed(_)) {
                ExitCode::from(4)
            } else {
                ExitCode::from(3)
            }
        }
    }
}

fn cmd_dev_sign(args: &[String]) -> ExitCode {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let secret = match require(args, "--secret") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let payload_path = match require(args, "--payload") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let payload = match std::fs::read(payload_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cannot read payload {payload_path}: {e}");
            return ExitCode::from(2);
        }
    };
    let timestamp: i64 = match flag(args, "--timestamp") {
        Some(v) => match v.parse() {
            Ok(t) => t,
            Err(_) => {
                eprintln!("--timestamp must be a number");
                return ExitCode::from(2);
            }
        },
        None => daf_licence::now_unix(),
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(&payload);
    let signature = hex::encode(mac.finalize().into_bytes());
    println!("t={timestamp},v1={signature}");
    ExitCode::SUCCESS
}

fn cmd_verify(args: &[String]) -> ExitCode {
    let token_path = match require(args, "--token") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let pub_path = match require(args, "--pubkey") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let pub_text = match std::fs::read_to_string(pub_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cannot read public key record {pub_path}: {e}");
            return ExitCode::from(2);
        }
    };
    let pub_record: serde_json::Value = match serde_json::from_str(&pub_text) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("public key record {pub_path} is not JSON");
            return ExitCode::from(2);
        }
    };
    let pub_hex = pub_record
        .get("public_key_hex")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let pub_bytes = match hex::decode(pub_hex) {
        Ok(b) => b,
        Err(_) => {
            eprintln!("public key record carries no valid public_key_hex");
            return ExitCode::from(2);
        }
    };
    let vk = match daf_crypto::VerifyingKey::new(daf_crypto::SignatureAlgorithm::MlDsa65, pub_bytes)
    {
        Ok(k) => k,
        Err(e) => {
            eprintln!("public key record is not an ML-DSA-65 key: {e}");
            return ExitCode::from(3);
        }
    };
    let policy = daf_licence::EnforcementPolicy {
        required_scope: flag(args, "--require-scope").map(str::to_string),
        ..daf_licence::EnforcementPolicy::default()
    };
    let guard = match daf_licence::LicenceGuard::load(Path::new(token_path), &vk, policy) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("licence verification REFUSED: {e}");
            return ExitCode::from(3);
        }
    };
    let decision = guard.check_now();
    match &decision {
        daf_licence::Enforcement::Allow { state } => {
            println!(
                "licence {} state {} — service may start",
                guard.claims().licence_id,
                state.name()
            );
            ExitCode::SUCCESS
        }
        daf_licence::Enforcement::AllowWithWarning { warning, .. } => {
            println!(
                "licence {} — service may start with warning",
                guard.claims().licence_id
            );
            println!("{warning}");
            ExitCode::SUCCESS
        }
        daf_licence::Enforcement::Refuse { reason, .. } => {
            eprintln!("licence enforcement REFUSES service start: {reason}");
            ExitCode::from(3)
        }
    }
}

fn cmd_ledger(args: &[String]) -> ExitCode {
    let ledger_path = match require(args, "--ledger") {
        Ok(v) => v,
        Err(code) => return code,
    };
    match IssuanceLedger::open(Path::new(ledger_path)) {
        Ok(ledger) => {
            println!(
                "issuance ledger: {} entries, hash chain verified",
                ledger.entries().len()
            );
            for entry in ledger.entries() {
                println!(
                    "#{} {} licensee={} scope=[{}] channel={} payment={} issued={} expires={} hash={}",
                    entry.seq,
                    entry.licence_id,
                    entry.licensee,
                    entry.scope.join(","),
                    entry.channel,
                    entry.payment_id.as_deref().unwrap_or("-"),
                    entry.issued_at_unix,
                    entry.expires_at_unix,
                    entry.entry_hash
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("issuance ledger refused: {e}");
            ExitCode::from(3)
        }
    }
}
