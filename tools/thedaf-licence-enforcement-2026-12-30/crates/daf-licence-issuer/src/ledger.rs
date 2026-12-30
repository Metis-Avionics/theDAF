//! The issuance ledger: append-only, hash-chained, JSONL.
//!
//! Every issuance appends one record. Each record carries the hash
//! of the previous record, and its own hash over that chain, so the
//! ledger answers "was anything issued that is not recorded here,
//! or was a record altered?" by re-verification — which
//! [`IssuanceLedger::open`] does on every open, failing closed on a
//! broken chain rather than issuing on top of a suspect record.
//!
//! This is the maintenance-ledger pattern from the estate's policy
//! programme (append-only, hash-chained, cost/audit record) applied
//! to issuance. The ledger is the licensor's evidence of what it
//! issued, to whom, bound to which payment.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use daf_licence::Claims;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Why the ledger refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    /// The ledger file could not be read or written.
    #[error("issuance ledger I/O error ({path}): {source}")]
    Io {
        /// The ledger path.
        path: String,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// A ledger line does not parse.
    #[error("issuance ledger line {line} is malformed: {detail}")]
    Malformed {
        /// 1-based line number.
        line: usize,
        /// What is wrong.
        detail: String,
    },
    /// The hash chain does not verify: a record was altered, or an
    /// entry is missing.
    #[error("issuance ledger hash chain broken at line {line}: {detail}")]
    ChainBroken {
        /// 1-based line number of the first bad record.
        line: usize,
        /// What failed.
        detail: String,
    },
}

/// One issuance, as recorded. The record binds the licence claims to
/// the payment that triggered issuance (if any) and to the previous
/// record's hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuanceRecord {
    /// Position in the ledger, from 1.
    pub seq: u64,
    /// The issued licence's id.
    pub licence_id: String,
    /// The licensee.
    pub licensee: String,
    /// The issued scope.
    pub scope: Vec<String>,
    /// Issue instant (Unix seconds).
    pub issued_at_unix: i64,
    /// Expiry instant (Unix seconds).
    pub expires_at_unix: i64,
    /// Grace days after expiry.
    pub grace_days: u32,
    /// The payment id this issuance is bound to (idempotency key),
    /// if payment-triggered.
    pub payment_id: Option<String>,
    /// The rail: `manual`, `stripe`, `x402`.
    pub channel: String,
    /// The licensor key id that signed the token.
    pub issuer_key_id: String,
    /// SHA-256 (hex) of the delivered token document.
    pub token_sha256: String,
    /// Hash of the previous record (`"GENESIS"` for the first).
    pub prev_hash: String,
    /// This record's hash: SHA-256 over `prev_hash` and the
    /// canonical record content.
    pub entry_hash: String,
}

impl IssuanceRecord {
    /// Canonical content bytes for hashing: the record with the hash
    /// fields emptied, serialized in field order, domain-separated.
    fn content_bytes(&self, prev_hash: &str, entry_hash: &str) -> Vec<u8> {
        let mut copy = self.clone();
        copy.prev_hash = prev_hash.to_string();
        copy.entry_hash = entry_hash.to_string();
        let json = serde_json::to_string(&copy).unwrap_or_default();
        let mut bytes = b"daf-licence-issuance-ledger/v1\n".to_vec();
        bytes.extend_from_slice(json.as_bytes());
        bytes
    }

    /// Compute this record's hash from its content and chain link.
    fn compute_hash(&self) -> String {
        let bytes = self.content_bytes(&self.prev_hash, "");
        hex::encode(Sha256::digest(&bytes))
    }
}

/// An opened, chain-verified issuance ledger.
#[derive(Debug)]
pub struct IssuanceLedger {
    path: PathBuf,
    entries: Vec<IssuanceRecord>,
}

impl IssuanceLedger {
    /// Open the ledger at `path` (an absent file is an empty
    /// ledger), verifying the full hash chain. A ledger that does
    /// not verify is refused: issuance on top of a suspect record is
    /// how unrecorded licences happen.
    ///
    /// # Errors
    /// Returns [`LedgerError::Io`], [`LedgerError::Malformed`], or
    /// [`LedgerError::ChainBroken`] as applicable.
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        let mut entries = Vec::new();
        if path.exists() {
            let text = std::fs::read_to_string(path).map_err(|source| LedgerError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let mut prev_hash = "GENESIS".to_string();
            for (idx, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let record: IssuanceRecord =
                    serde_json::from_str(line).map_err(|e| LedgerError::Malformed {
                        line: idx + 1,
                        detail: e.to_string(),
                    })?;
                if record.prev_hash != prev_hash {
                    return Err(LedgerError::ChainBroken {
                        line: idx + 1,
                        detail: format!(
                            "prev_hash {:?} does not match the previous entry hash",
                            record.prev_hash
                        ),
                    });
                }
                if record.entry_hash != record.compute_hash() {
                    return Err(LedgerError::ChainBroken {
                        line: idx + 1,
                        detail: "entry_hash does not match the record content".to_string(),
                    });
                }
                prev_hash = record.entry_hash.clone();
                entries.push(record);
            }
        }
        Ok(Self {
            path: path.to_path_buf(),
            entries,
        })
    }

    /// All records, in issuance order.
    #[must_use]
    pub fn entries(&self) -> &[IssuanceRecord] {
        &self.entries
    }

    /// The record for a payment id, if one was issued against it.
    /// This lookup *is* the idempotency check for payment-triggered
    /// issuance.
    #[must_use]
    pub fn find_by_payment_id(&self, payment_id: &str) -> Option<&IssuanceRecord> {
        self.entries
            .iter()
            .find(|e| e.payment_id.as_deref() == Some(payment_id))
    }

    /// Append a record for `claims` and return it as recorded
    /// (with its chain hashes filled in).
    ///
    /// # Errors
    /// Returns [`LedgerError::Io`] if the append cannot be written.
    pub fn append(
        &mut self,
        claims: &Claims,
        payment_id: Option<&str>,
        channel: &str,
        token_sha256: &str,
    ) -> Result<IssuanceRecord, LedgerError> {
        let prev_hash = self
            .entries
            .last()
            .map_or_else(|| "GENESIS".to_string(), |e| e.entry_hash.clone());
        let mut record = IssuanceRecord {
            seq: u64::try_from(self.entries.len()).unwrap_or(u64::MAX) + 1,
            licence_id: claims.licence_id.clone(),
            licensee: claims.licensee.clone(),
            scope: claims.scope.clone(),
            issued_at_unix: claims.issued_at_unix,
            expires_at_unix: claims.expires_at_unix,
            grace_days: claims.grace_days,
            payment_id: payment_id.map(str::to_string),
            channel: channel.to_string(),
            issuer_key_id: claims.issuer_key_id.clone(),
            token_sha256: token_sha256.to_string(),
            prev_hash,
            entry_hash: String::new(),
        };
        record.entry_hash = record.compute_hash();
        let line = serde_json::to_string(&record).map_err(|e| LedgerError::Malformed {
            line: 0,
            detail: e.to_string(),
        })?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|source| LedgerError::Io {
                path: self.path.display().to_string(),
                source,
            })?;
        writeln!(file, "{line}").map_err(|source| LedgerError::Io {
            path: self.path.display().to_string(),
            source,
        })?;
        self.entries.push(record.clone());
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(id: &str) -> Claims {
        Claims {
            licence_id: id.to_string(),
            licensee: "Example Council".to_string(),
            scope: vec!["directus-rs".to_string()],
            issuer_key_id: "metis-licence-prototype-1".to_string(),
            issued_at_unix: 1_767_225_600,
            expires_at_unix: 1_798_761_600,
            grace_days: 30,
        }
    }

    fn temp_ledger(tag: &str) -> (std::path::PathBuf, IssuanceLedger) {
        let path = std::env::temp_dir().join(format!(
            "daf-licence-ledger-test-{}-{tag}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let ledger = IssuanceLedger::open(&path).expect("open");
        (path, ledger)
    }

    #[test]
    fn appends_chain_and_reopen_verifies() {
        let (path, mut ledger) = temp_ledger("chain");
        ledger
            .append(&claims("lic-a"), Some("pi_1"), "stripe", "aa")
            .expect("append 1");
        ledger
            .append(&claims("lic-b"), None, "manual", "bb")
            .expect("append 2");
        let reopened = IssuanceLedger::open(&path).expect("reopen verifies");
        assert_eq!(reopened.entries().len(), 2);
        assert_eq!(
            reopened
                .find_by_payment_id("pi_1")
                .map(|r| r.licence_id.as_str()),
            Some("lic-a")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tampered_ledger_refuses_to_open() {
        let (path, mut ledger) = temp_ledger("tamper");
        ledger
            .append(&claims("lic-a"), None, "manual", "aa")
            .expect("append");
        let text = std::fs::read_to_string(&path).expect("read");
        let tampered = text.replace("Example Council", "Mallory Council");
        std::fs::write(&path, tampered).expect("write");
        let err = IssuanceLedger::open(&path).expect_err("tampered ledger must refuse");
        assert!(matches!(err, LedgerError::ChainBroken { .. }), "got {err}");
        let _ = std::fs::remove_file(&path);
    }
}
