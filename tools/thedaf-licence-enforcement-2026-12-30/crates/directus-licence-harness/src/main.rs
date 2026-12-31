//! The directus-rs startup licence gate, as a runnable harness.
//!
//! This performs exactly the sequence the directus-rs binary runs
//! before it serves, in the same order, against the same
//! `daf-licence` API the in-tree integration calls:
//!
//! 1. load the licence token file the deployment holds;
//! 2. verify it against the licensor public key the deployment
//!    trusts (ML-DSA-65, offline);
//! 3. evaluate enforcement for the `directus-rs` scope;
//! 4. print the decision the binary acts on: serve, serve with the
//!    grace warning, or refuse to start with the named error.
//!
//! Scope honesty: as of this pack's run, the directus-rs clone at
//! `~/workspace/metis/finish/directus-rs` carries no licence seam in
//! `crates/api/src/main.rs` — the in-tree wiring belongs to the main
//! licence-enforcement brief. This harness proves the issued token
//! passes the gate code path itself (identical crate, identical
//! call sequence); it does not claim the clone's binary contains
//! the gate yet.
//!
//! Exit codes mirror the issuer CLI: 0 = may start (with warning
//! printed in grace), 3 = refused.

#![forbid(unsafe_code)]
#![deny(warnings)]

use std::path::Path;
use std::process::ExitCode;

use daf_licence::{Enforcement, EnforcementPolicy, LicenceGuard};

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(token_path), Some(pub_path)) = (flag(&args, "--token"), flag(&args, "--pubkey"))
    else {
        eprintln!("usage: directus-licence-harness --token TOKEN.json --pubkey KEY.pub.json");
        return ExitCode::from(2);
    };
    let pub_text = match std::fs::read_to_string(pub_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("harness: cannot read licensor public key record {pub_path}: {e}");
            return ExitCode::from(2);
        }
    };
    let pub_record: serde_json::Value = match serde_json::from_str(&pub_text) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("harness: licensor public key record is not JSON");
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
            eprintln!("harness: licensor public key record carries no valid public_key_hex");
            return ExitCode::from(2);
        }
    };
    let vk = match daf_crypto::VerifyingKey::new(daf_crypto::SignatureAlgorithm::MlDsa65, pub_bytes)
    {
        Ok(k) => k,
        Err(e) => {
            eprintln!("harness: licensor public key is not an ML-DSA-65 key: {e}");
            return ExitCode::from(3);
        }
    };
    // The gate: this is the call sequence the directus-rs startup
    // performs, requiring the "directus-rs" scope.
    let policy = EnforcementPolicy {
        required_scope: Some("directus-rs".to_string()),
        ..EnforcementPolicy::default()
    };
    let guard = match LicenceGuard::load(Path::new(token_path), &vk, policy) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("directus-rs licence gate: REFUSED — token does not verify: {e}");
            return ExitCode::from(3);
        }
    };
    match guard.check_now() {
        Enforcement::Allow { state } => {
            println!(
                "directus-rs licence gate: licence {} ({}) state {} — starting the service",
                guard.claims().licence_id,
                guard.claims().licensee,
                state.name()
            );
            ExitCode::SUCCESS
        }
        Enforcement::AllowWithWarning { warning, .. } => {
            println!(
                "directus-rs licence gate: licence {} — starting the service with warning",
                guard.claims().licence_id
            );
            println!("{warning}");
            ExitCode::SUCCESS
        }
        Enforcement::Refuse { reason, .. } => {
            eprintln!("directus-rs licence gate: REFUSED — {reason}");
            ExitCode::from(3)
        }
    }
}
