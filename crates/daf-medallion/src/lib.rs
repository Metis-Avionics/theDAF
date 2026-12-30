//! `daf-medallion` — bronze/silver/gold ingestion for the Data Access
//! Factory, gold projected over [`daf_six`] tiers.
//!
//! Rust port of the contract-proving Python prototype
//! (`thedaf-medallion-2026-12-25`, 9/9 prototype-package scope). Same
//! semantics, fail-closed throughout:
//!
//! * **Bronze** — raw evidence, append-only and hash-chained. No update,
//!   no delete, by construction. Tenant stamped at ingest; secret-shaped
//!   payloads refused whole at the door.
//! * **Silver** — canonicalised, validated, deduped. Failures are
//!   quarantined with named reasons and lineage; nothing is silently
//!   dropped.
//! * **Gold** — curated context records for downstream consumers
//!   (mitred). Promotion is a fail-closed quality gate; below-bar records
//!   are held and named, never promoted. `report_ready` requires a
//!   framework mapping, so board/report consumers never see unmapped
//!   gold as ready.
//!
//! Lineage bronze→silver→gold is carried on every record and
//! reprocessing bronze is deterministic ([`rebuild_hash`]).
//!
//! ## theSix tier mapping (design; gold projection built)
//!
//! | Layer | Tiers | CAP posture |
//! |---|---|---|
//! | Bronze | L4 Sled spool → L6 Postgres authority | CP at authority; spool AP-labelled |
//! | Silver | L5 Oxigraph/HelixDB graph + L6 authority | AP labelled copy, L6 wins |
//! | Gold | L0–L5 ladder via [`daf_six::DafCache`] | AP labelled, freshness stamped, never verdict |
//! | Quarantine | L6 authority only | CP; held records never served as context |
//!
//! [`MedallionCache`] is the built slice of that mapping: gold records
//! publish/fetch through the native thesix ladder behind `daf-six`.
//! Bronze/silver persistence tiers, the PQC envelope (ML-KEM-768 +
//! AES-256-GCM via daf-crypto, per-tenant-per-tier keys) and live
//! Oxigraph/HelixDB ingest remain design/serialisation-level, labelled
//! as such on every record and emitter.
//!
//! External severity/context in gold is input, never a verdict — the
//! signed FindingPolicy gate downstream still arbitrates promotion to
//! findings.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Medallion schema version stamped into lineage.
pub const SCHEMA_VERSION: u32 = 1;
/// Transform version stamped into lineage and gold ids.
pub const TRANSFORM_VERSION: &str = "medallion/v1";
/// Default gold quality-gate completeness bar.
pub const DEFAULT_MIN_COMPLETENESS: f64 = 0.6;
/// Frameworks a silver record may reference; anything else quarantines.
pub const FRAMEWORKS: [&str; 6] = ["attack", "d3fend", "atlas", "capec", "cwe", "cvss"];

/// Named, fail-closed refusal. Every variant is a door closing, never a
/// silent coercion.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MedallionError {
    /// Bronze store constructed without a tenant.
    #[error("tenant_required")]
    TenantRequired,
    /// Ingest tenant differs from the store tenant.
    #[error("tenant_mismatch:{given}!={store}")]
    TenantMismatch {
        /// Tenant presented at ingest.
        given: String,
        /// Tenant the store is stamped with.
        store: String,
    },
    /// Source, external id or received-at missing/empty at ingest.
    #[error("bronze_required_field_missing")]
    BronzeRequiredFieldMissing,
    /// Bronze payload is not a JSON object.
    #[error("bronze_payload_not_object")]
    BronzePayloadNotObject,
    /// Secret-shaped key or value refused whole at the bronze door.
    #[error("secret_pattern_refused_bronze")]
    SecretPatternRefused,
    /// Hash chain broken at the named bronze record.
    #[error("bronze_chain_break:{0}")]
    BronzeChainBreak(String),
    /// Stored payload no longer hashes to its content hash.
    #[error("bronze_tamper:{0}")]
    BronzeTamper(String),
    /// Silver record presented to gold under a different tenant.
    #[error("tenant_mismatch_gold:{given}!={store}")]
    TenantMismatchGold {
        /// Tenant on the silver record.
        given: String,
        /// Tenant gold promotion was requested for.
        store: String,
    },
    /// Gold projection through daf-six failed.
    #[error("gold_cache:{0}")]
    GoldCache(String),
    /// Cached gold bytes did not decode as a gold record.
    #[error("gold_cache_decode:{0}")]
    GoldCacheDecode(String),
}

/// Canonical JSON: object keys sorted at every depth, no whitespace.
/// The hash input for every content/dedupe/gold id in this crate, so it
/// must not depend on `serde_json` feature flags (`preserve_order`).
#[must_use]
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            out.push('{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".into()));
                out.push(':');
                write_canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Secret-shaped key names refused at the bronze door. The Python
/// prototype scanned values only (`api_key=...` in a note); the port
/// also refuses secret-named keys, which canonical JSON hid from the
/// prototype regex. Fail-closed divergence, recorded in the pack.
fn secret_shaped_key(key: &str) -> bool {
    let k = key.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    matches!(
        k.as_str(),
        "secret"
            | "password"
            | "passwd"
            | "token"
            | "api_key"
            | "apikey"
            | "access_token"
            | "auth_token"
            | "private_key"
            | "client_secret"
    ) || k.ends_with("_secret")
        || k.ends_with("_password")
        || k.ends_with("_token")
}

fn secret_shaped_value(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "api_key=",
        "api-key=",
        "apikey=",
        "secret=",
        "secret:",
        "password=",
        "password:",
        "token=",
        "token:",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn contains_secret(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| secret_shaped_key(k) || contains_secret(v)),
        Value::Array(items) => items.iter().any(contains_secret),
        Value::String(s) => secret_shaped_value(s),
        _ => false,
    }
}

// ---------------------------------------------------------------- bronze

/// PQC envelope metadata. Design only in this crate: the envelope is
/// applied by daf-crypto in the real theDAF; `status` says so on every
/// record and no plaintext-at-rest claim is made here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Intended algorithm suite.
    pub alg: String,
    /// Application status (`design_only_prototype` until daf-crypto wires it).
    pub status: String,
    /// Key scope the envelope will use.
    pub key_scope: String,
}

impl Default for Envelope {
    fn default() -> Self {
        Self {
            alg: "ML-KEM-768+AES-256-GCM".into(),
            status: "design_only_prototype".into(),
            key_scope: "per-tenant-per-tier".into(),
        }
    }
}

/// One raw evidence record in bronze. Immutable once ingested: the
/// store exposes no mutation path and the payload is owned (the Python
/// prototype's shared-reference hole cannot recur — ingest takes the
/// value by ownership).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BronzeRecord {
    /// Deterministic id from tenant/source/external id/content hash.
    pub bronze_id: String,
    /// Tenant stamped at ingest.
    pub tenant: String,
    /// Ingest source name.
    pub source: String,
    /// Source-side identifier.
    pub external_id: String,
    /// Caller-supplied receive timestamp (RFC 3339 expected).
    pub received_at: String,
    /// Raw payload, exactly as ingested.
    pub payload: Value,
    /// SHA-256 over the canonical payload.
    pub content_hash: String,
    /// Previous record's content hash, or `GENESIS`.
    pub prev_hash: String,
    /// PQC envelope metadata (design only, see [`Envelope`]).
    pub envelope: Envelope,
}

/// Append-only raw evidence for one tenant. No update, no delete — by
/// construction.
#[derive(Debug, Clone)]
pub struct BronzeStore {
    tenant: String,
    records: Vec<BronzeRecord>,
}

impl BronzeStore {
    /// Open a bronze store stamped with `tenant`.
    ///
    /// # Errors
    /// [`MedallionError::TenantRequired`] on an empty tenant.
    pub fn new(tenant: &str) -> Result<Self, MedallionError> {
        if tenant.is_empty() {
            return Err(MedallionError::TenantRequired);
        }
        Ok(Self {
            tenant: tenant.to_string(),
            records: Vec::new(),
        })
    }

    /// Tenant this store is stamped with.
    #[must_use]
    pub fn tenant(&self) -> &str {
        &self.tenant
    }

    /// Records in ingest order.
    #[must_use]
    pub fn records(&self) -> &[BronzeRecord] {
        &self.records
    }

    /// Ingest one raw payload. `tenant`, when presented, must match the
    /// store tenant — cross-tenant ingest refuses by name.
    ///
    /// # Errors
    /// Tenant mismatch, missing required field, non-object payload, or
    /// secret-shaped key/value anywhere in the payload.
    pub fn ingest(
        &mut self,
        source: &str,
        external_id: &str,
        received_at: &str,
        payload: Value,
        tenant: Option<&str>,
    ) -> Result<BronzeRecord, MedallionError> {
        if let Some(given) = tenant
            && given != self.tenant
        {
            return Err(MedallionError::TenantMismatch {
                given: given.to_string(),
                store: self.tenant.clone(),
            });
        }
        if source.is_empty() || external_id.is_empty() || received_at.is_empty() {
            return Err(MedallionError::BronzeRequiredFieldMissing);
        }
        if !payload.is_object() {
            return Err(MedallionError::BronzePayloadNotObject);
        }
        if contains_secret(&payload) {
            return Err(MedallionError::SecretPatternRefused);
        }
        let content_hash = sha256_hex(&canonical(&payload));
        let prev_hash = self
            .records
            .last()
            .map_or_else(|| "GENESIS".to_string(), |r| r.content_hash.clone());
        let bronze_id = format!(
            "brz_{}",
            &sha256_hex(&format!(
                "{}|{source}|{external_id}|{content_hash}",
                self.tenant
            ))[..16]
        );
        let record = BronzeRecord {
            bronze_id,
            tenant: self.tenant.clone(),
            source: source.to_string(),
            external_id: external_id.to_string(),
            received_at: received_at.to_string(),
            payload,
            content_hash,
            prev_hash,
            envelope: Envelope::default(),
        };
        self.records.push(record.clone());
        Ok(record)
    }

    /// Verify the hash chain and every content hash. Runs before any
    /// transform; tamper or chain break refuses naming the record.
    ///
    /// # Errors
    /// [`MedallionError::BronzeChainBreak`] or
    /// [`MedallionError::BronzeTamper`].
    pub fn verify_chain(&self) -> Result<(), MedallionError> {
        let mut prev = "GENESIS".to_string();
        for rec in &self.records {
            if rec.prev_hash != prev {
                return Err(MedallionError::BronzeChainBreak(rec.bronze_id.clone()));
            }
            if rec.content_hash != sha256_hex(&canonical(&rec.payload)) {
                return Err(MedallionError::BronzeTamper(rec.bronze_id.clone()));
            }
            prev.clone_from(&rec.content_hash);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- silver

/// Lineage carried bronze→silver→gold on every record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lineage {
    /// Bronze record this derives from.
    pub bronze_id: String,
    /// Ingest source.
    pub source: String,
    /// Source-side identifier.
    pub external_id: String,
    /// Bronze content hash.
    pub content_hash: String,
    /// Transform version that produced the record.
    pub transform: String,
    /// Schema version that produced the record.
    pub schema_version: u32,
    /// Silver record this derives from (gold only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub silver_id: Option<String>,
}

fn lineage_of(rec: &BronzeRecord) -> Lineage {
    Lineage {
        bronze_id: rec.bronze_id.clone(),
        source: rec.source.clone(),
        external_id: rec.external_id.clone(),
        content_hash: rec.content_hash.clone(),
        transform: TRANSFORM_VERSION.to_string(),
        schema_version: SCHEMA_VERSION,
        silver_id: None,
    }
}

/// Per-record silver quality scores.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Quality {
    /// Fraction of entity/kind/observed-at/attributes/refs present.
    pub completeness: f64,
    /// Validity score (1.0 for records that passed silver validation).
    pub validity: f64,
    /// Whether any framework reference is present.
    pub framework_mapped: bool,
}

/// One canonical, validated, deduped silver record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SilverRecord {
    /// Deterministic id from the dedupe key.
    pub silver_id: String,
    /// Tenant.
    pub tenant: String,
    /// Normalised entity name (lowercase).
    pub entity: String,
    /// Normalised record kind (lowercase).
    pub kind: String,
    /// Observation timestamp as presented (RFC 3339, validated).
    pub observed_at: String,
    /// Canonical attributes object.
    pub attributes: Map<String, Value>,
    /// Framework references, keys restricted to [`FRAMEWORKS`].
    pub framework_refs: Map<String, Value>,
    /// Bronze lineage.
    pub lineage: Lineage,
    /// Quality scores.
    pub quality: Quality,
}

/// A record silver refused, with named reasons and lineage. Quarantine
/// is a first-class output — nothing is silently dropped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quarantine {
    /// Bronze record refused.
    pub bronze_id: String,
    /// Tenant.
    pub tenant: String,
    /// Named refusal reasons (duplicates name the surviving silver id).
    pub reasons: Vec<String>,
    /// Bronze lineage.
    pub lineage: Lineage,
}

fn normalise(payload: &Map<String, Value>) -> Map<String, Value> {
    payload
        .iter()
        .map(|(k, v)| {
            let key = k.trim().to_ascii_lowercase().replace(' ', "_");
            let value = match v {
                Value::String(s) => Value::String(s.trim().to_string()),
                other => other.clone(),
            };
            (key, value)
        })
        .collect()
}

fn string_field(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Canonicalise + validate + dedupe bronze into silver. Failures are
/// quarantined with reasons; the chain is verified first.
///
/// `observed_at` must parse as an RFC 3339 timestamp (jiff) — stricter
/// than the prototype's prefix regex, fail-closed divergence recorded
/// in the pack.
///
/// # Errors
/// Bronze chain verification failure.
pub fn to_silver(
    bronze: &BronzeStore,
) -> Result<(Vec<SilverRecord>, Vec<Quarantine>), MedallionError> {
    bronze.verify_chain()?;
    let mut silver = Vec::new();
    let mut quarantine = Vec::new();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();

    for rec in bronze.records() {
        let payload = rec.payload.as_object().cloned().unwrap_or_default();
        let p = normalise(&payload);
        let entity = string_field(&p, "entity").to_ascii_lowercase();
        let kind = string_field(&p, "kind").to_ascii_lowercase();
        let observed_at = string_field(&p, "observed_at");

        let mut reasons: Vec<String> = Vec::new();
        if entity.is_empty() {
            reasons.push("missing_entity".into());
        }
        if kind.is_empty() {
            reasons.push("missing_kind".into());
        }
        if observed_at.parse::<jiff::Timestamp>().is_err() {
            reasons.push("bad_observed_at".into());
        }
        let refs = match p.get("framework_refs") {
            None => Map::new(),
            Some(Value::Object(refs)) if refs.keys().all(|k| FRAMEWORKS.contains(&k.as_str())) => {
                refs.clone()
            }
            Some(_) => {
                reasons.push("unknown_framework_ref".into());
                Map::new()
            }
        };
        if !reasons.is_empty() {
            quarantine.push(Quarantine {
                bronze_id: rec.bronze_id.clone(),
                tenant: rec.tenant.clone(),
                reasons,
                lineage: lineage_of(rec),
            });
            continue;
        }

        let attributes = match p.get("attributes") {
            Some(Value::Object(attrs)) => attrs.clone(),
            _ => Map::new(),
        };
        let dedupe_key = sha256_hex(&canonical(&Value::Array(vec![
            Value::String(rec.tenant.clone()),
            Value::String(entity.clone()),
            Value::String(kind.clone()),
            Value::String(observed_at.clone()),
            Value::Object(attributes.clone()),
        ])));
        if let Some(surviving) = seen.get(&dedupe_key) {
            quarantine.push(Quarantine {
                bronze_id: rec.bronze_id.clone(),
                tenant: rec.tenant.clone(),
                reasons: vec![format!("duplicate_of:{surviving}")],
                lineage: lineage_of(rec),
            });
            continue;
        }
        let silver_id = format!("slv_{}", &dedupe_key[..16]);
        seen.insert(dedupe_key, silver_id.clone());

        let present = [
            !entity.is_empty(),
            !kind.is_empty(),
            !observed_at.is_empty(),
            !attributes.is_empty(),
            !refs.is_empty(),
        ]
        .iter()
        .filter(|present| **present)
        .count();
        #[allow(clippy::cast_precision_loss)]
        let completeness = (present as f64 / 5.0 * 1000.0).round() / 1000.0;
        let quality = Quality {
            completeness,
            validity: 1.0,
            framework_mapped: !refs.is_empty(),
        };
        silver.push(SilverRecord {
            silver_id,
            tenant: rec.tenant.clone(),
            entity,
            kind,
            observed_at,
            attributes,
            framework_refs: refs,
            lineage: lineage_of(rec),
            quality,
        });
    }
    Ok((silver, quarantine))
}

// ------------------------------------------------------------------ gold

/// Gold feature set consumed downstream.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GoldFeatures {
    /// Number of silver attributes.
    pub attribute_count: usize,
    /// Whether framework-mapped.
    pub framework_mapped: bool,
    /// Silver completeness carried through.
    pub completeness: f64,
}

/// One curated gold context record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoldRecord {
    /// Deterministic id from silver id + transform version.
    pub gold_id: String,
    /// Tenant.
    pub tenant: String,
    /// Entity.
    pub entity: String,
    /// Kind.
    pub kind: String,
    /// Observation timestamp.
    pub observed_at: String,
    /// Feature set.
    pub features: GoldFeatures,
    /// Framework references.
    pub framework_refs: Map<String, Value>,
    /// True only when framework-mapped.
    pub report_ready: bool,
    /// Full lineage including silver id.
    pub lineage: Lineage,
}

/// A silver record the gold quality gate held, named with its score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    /// Silver record held.
    pub silver_id: String,
    /// Hold reason (`quality_gate`).
    pub reason: String,
    /// Completeness that fell below the bar.
    pub completeness: f64,
}

/// Promote silver to gold through the fail-closed quality gate:
/// below-bar records are held and named, tenant mismatch refuses whole.
///
/// # Errors
/// [`MedallionError::TenantMismatchGold`] if any silver record belongs
/// to another tenant.
pub fn to_gold(
    silver: &[SilverRecord],
    tenant: &str,
    min_completeness: f64,
) -> Result<(Vec<GoldRecord>, Vec<Held>), MedallionError> {
    let mut gold = Vec::new();
    let mut held = Vec::new();
    for s in silver {
        if s.tenant != tenant {
            return Err(MedallionError::TenantMismatchGold {
                given: s.tenant.clone(),
                store: tenant.to_string(),
            });
        }
        if s.quality.completeness < min_completeness {
            held.push(Held {
                silver_id: s.silver_id.clone(),
                reason: "quality_gate".into(),
                completeness: s.quality.completeness,
            });
            continue;
        }
        let mut lineage = s.lineage.clone();
        lineage.silver_id = Some(s.silver_id.clone());
        gold.push(GoldRecord {
            gold_id: format!(
                "gld_{}",
                &sha256_hex(&format!("{}{TRANSFORM_VERSION}", s.silver_id))[..16]
            ),
            tenant: tenant.to_string(),
            entity: s.entity.clone(),
            kind: s.kind.clone(),
            observed_at: s.observed_at.clone(),
            features: GoldFeatures {
                attribute_count: s.attributes.len(),
                framework_mapped: s.quality.framework_mapped,
                completeness: s.quality.completeness,
            },
            framework_refs: s.framework_refs.clone(),
            report_ready: s.quality.framework_mapped,
            lineage,
        });
    }
    Ok((gold, held))
}

/// Deterministic reprocess bronze→silver→gold; returns the gold hash.
/// Same bronze in, same hash out — the replay/rebuild contract.
///
/// # Errors
/// Chain verification or tenant mismatch.
pub fn rebuild_hash(bronze: &BronzeStore, tenant: &str) -> Result<String, MedallionError> {
    let (silver, _) = to_silver(bronze)?;
    let (gold, _) = to_gold(&silver, tenant, DEFAULT_MIN_COMPLETENESS)?;
    let value =
        serde_json::to_value(&gold).map_err(|e| MedallionError::GoldCacheDecode(e.to_string()))?;
    Ok(sha256_hex(&canonical(&value)))
}

// ------------------------------------------------------- downstream emit

fn turtle_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Oxigraph serialisation: deterministic Turtle, named graph per
/// tenant, gold→bronze lineage triples. Serialisation only — live
/// ingest is unproven and labelled as such in the pack.
#[must_use]
pub fn gold_to_turtle(gold: &[GoldRecord], tenant: &str) -> String {
    let mut sorted: Vec<&GoldRecord> = gold.iter().collect();
    sorted.sort_by(|a, b| a.gold_id.cmp(&b.gold_id));
    let mut lines = vec![
        format!("# named graph: urn:medallion:tenant:{tenant}"),
        "@prefix med: <urn:medallion:> .".to_string(),
    ];
    for g in sorted {
        lines.push(format!(
            "<urn:medallion:gold:{}> med:entity \"{}\" ; med:kind \"{}\" ; \
             med:bronze <urn:medallion:bronze:{}> .",
            g.gold_id,
            turtle_escape(&g.entity),
            turtle_escape(&g.kind),
            g.lineage.bronze_id
        ));
    }
    lines.join("\n") + "\n"
}

/// One hybrid-search index document emitted from gold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HybridDoc {
    /// Document id (the gold id).
    pub doc_id: String,
    /// Tenant.
    pub tenant: String,
    /// Indexable text: entity, kind, canonical framework refs.
    pub text: String,
    /// Entities for the graph lane.
    pub entities: Vec<String>,
    /// Lineage provenance for citation.
    pub provenance: Lineage,
}

/// Hybrid-index documents for BM25 + vector + graph fusion downstream.
#[must_use]
pub fn gold_to_hybrid_docs(gold: &[GoldRecord]) -> Vec<HybridDoc> {
    gold.iter()
        .map(|g| HybridDoc {
            doc_id: g.gold_id.clone(),
            tenant: g.tenant.clone(),
            text: format!(
                "{} {} {}",
                g.entity,
                g.kind,
                canonical(&Value::Object(g.framework_refs.clone()))
            ),
            entities: vec![g.entity.clone()],
            provenance: g.lineage.clone(),
        })
        .collect()
}

/// living.toml sync-log fragment for the Rig agent loop: gold arrivals
/// join session/change/handover/sync history, so replay/rewind sees
/// them as decision inputs, not invisible state.
#[must_use]
pub fn gold_to_living_fragment(gold: &[GoldRecord], tenant: &str) -> String {
    let mut sorted: Vec<&GoldRecord> = gold.iter().collect();
    sorted.sort_by(|a, b| a.gold_id.cmp(&b.gold_id));
    let mut lines = vec![format!(
        "# tenant = \"{tenant}\"  (fragment; merge into living.toml)"
    )];
    for g in sorted {
        lines.push("[[logs]]".into());
        lines.push(format!("id = \"sync-{}\"", g.gold_id));
        lines.push("kind = \"sync\"".into());
        lines.push(format!("at = \"{}\"", g.observed_at));
        lines.push(format!(
            "summary = \"gold context {} {}\"",
            g.entity.replace('"', "'"),
            g.kind.replace('"', "'")
        ));
        lines.push(format!("refs = [\"{}\"]", g.lineage.bronze_id));
        lines.push(String::new());
    }
    lines.join("\n")
}

// ------------------------------------------------- gold over daf-six tiers

/// Gold projection over the daf-six cache ladder: publish/fetch gold
/// records through [`daf_six::DafCache`] (native thesix L0..L5 stubs +
/// memory pool behind `StrictPolicy`). AP-labelled context, freshness
/// is the caller's stamp, never a verdict.
#[derive(Clone)]
pub struct MedallionCache {
    cache: Arc<daf_six::DafCache>,
}

impl std::fmt::Debug for MedallionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MedallionCache").finish_non_exhaustive()
    }
}

impl Default for MedallionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MedallionCache {
    /// Projection over a fresh native ladder ([`daf_six::native_cache`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: daf_six::native_cache(),
        }
    }

    /// Projection over a caller-built ladder (real tiers in production).
    #[must_use]
    pub fn with_cache(cache: Arc<daf_six::DafCache>) -> Self {
        Self { cache }
    }

    fn key(tenant: &str, gold_id: &str) -> String {
        format!("medallion:gold:{tenant}:{gold_id}")
    }

    /// Publish gold records to the ladder. Returns the count published.
    /// Records are stored as plain JSON projections — gold is curated
    /// context, not a sealed payload; sensitive projections belong on
    /// the `Signed`/`Sealed` daf-six paths, not here.
    ///
    /// # Errors
    /// Empty tenant/gold id, serialisation, or ladder failure.
    pub async fn publish_gold(&self, gold: &[GoldRecord]) -> Result<usize, MedallionError> {
        use daf_six::DafCacheExt as _;
        for g in gold {
            if g.tenant.is_empty() || g.gold_id.is_empty() {
                return Err(MedallionError::GoldCache(
                    "gold tenant/id must not be empty".into(),
                ));
            }
            let bytes = serde_json::to_vec(g)
                .map_err(|e| MedallionError::GoldCacheDecode(e.to_string()))?;
            self.cache
                .daf_set(
                    &Self::key(&g.tenant, &g.gold_id),
                    daf_six::DafCacheValue::Plain(bytes),
                )
                .await
                .map_err(|e| MedallionError::GoldCache(e.0))?;
        }
        Ok(gold.len())
    }

    /// Fetch one gold record by tenant + id. A cached record whose
    /// tenant does not match the requested tenant refuses — the key is
    /// framing, the record is checked anyway.
    ///
    /// # Errors
    /// Ladder failure, undecodable bytes, or tenant mismatch.
    pub async fn fetch_gold(
        &self,
        tenant: &str,
        gold_id: &str,
    ) -> Result<Option<GoldRecord>, MedallionError> {
        use daf_six::DafCacheExt as _;
        let value = self
            .cache
            .daf_get(&Self::key(tenant, gold_id))
            .await
            .map_err(|e| MedallionError::GoldCache(e.0))?;
        match value {
            None => Ok(None),
            Some(daf_six::DafCacheValue::Plain(bytes)) => {
                let record: GoldRecord = serde_json::from_slice(&bytes)
                    .map_err(|e| MedallionError::GoldCacheDecode(e.to_string()))?;
                if record.tenant != tenant {
                    return Err(MedallionError::TenantMismatchGold {
                        given: record.tenant,
                        store: tenant.to_string(),
                    });
                }
                Ok(Some(record))
            }
            Some(_) => Err(MedallionError::GoldCacheDecode(
                "gold projection is not a plain record".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn good() -> Value {
        json!({
            "entity": "Web-Server-01",
            "kind": "Observation",
            "observed_at": "2026-12-25T10:00:00Z",
            "attributes": {"port": 443},
            "framework_refs": {"attack": ["T1190"]}
        })
    }

    fn store_with(payloads: Vec<Value>) -> BronzeStore {
        let mut store = BronzeStore::new("acme").unwrap();
        for (i, payload) in payloads.into_iter().enumerate() {
            store
                .ingest(
                    "scanner",
                    &format!("ext-{i}"),
                    "2026-12-25T10:00:01Z",
                    payload,
                    None,
                )
                .unwrap();
        }
        store
    }

    #[test]
    fn bronze_chain_and_ids_deterministic() {
        let a = store_with(vec![good(), good()]);
        let b = store_with(vec![good(), good()]);
        assert_eq!(a.records(), b.records());
        a.verify_chain().unwrap();
        assert_eq!(a.records()[0].prev_hash, "GENESIS");
        assert_eq!(a.records()[1].prev_hash, a.records()[0].content_hash);
    }

    #[test]
    fn bronze_tamper_and_chain_break_refuse_named() {
        let mut store = store_with(vec![good()]);
        store.records[0].payload = json!({"entity": "other"});
        assert!(matches!(
            store.verify_chain(),
            Err(MedallionError::BronzeTamper(_))
        ));

        let mut store = store_with(vec![good(), good()]);
        store.records[1].prev_hash = "forged".into();
        assert!(matches!(
            store.verify_chain(),
            Err(MedallionError::BronzeChainBreak(_))
        ));
    }

    #[test]
    fn bronze_tenant_and_secret_refused() {
        assert_eq!(
            BronzeStore::new("").unwrap_err(),
            MedallionError::TenantRequired
        );
        let mut store = BronzeStore::new("acme").unwrap();
        assert!(matches!(
            store.ingest("s", "e", "t", good(), Some("other")),
            Err(MedallionError::TenantMismatch { .. })
        ));
        // Secret in a string value (prototype behaviour).
        let mut payload = good();
        payload["note"] = json!("api_key=fixture-value");
        assert_eq!(
            store.ingest("s", "e", "t", payload, None).unwrap_err(),
            MedallionError::SecretPatternRefused
        );
        // Secret-named key (port hardening beyond the prototype).
        let mut payload = good();
        payload["api_key"] = json!("fixture-value");
        assert_eq!(
            store.ingest("s", "e", "t", payload, None).unwrap_err(),
            MedallionError::SecretPatternRefused
        );
        assert_eq!(
            store
                .ingest("s", "e", "t", json!([1, 2]), None)
                .unwrap_err(),
            MedallionError::BronzePayloadNotObject
        );
        assert_eq!(
            store.ingest("", "e", "t", good(), None).unwrap_err(),
            MedallionError::BronzeRequiredFieldMissing
        );
    }

    #[test]
    fn silver_quarantines_invalid_and_duplicates_never_drops() {
        let store = store_with(vec![
            good(),
            good(),
            json!({"kind": "x", "observed_at": "not-a-time",
                   "framework_refs": {"bogus": []}}),
        ]);
        let (silver, quarantine) = to_silver(&store).unwrap();
        assert_eq!(silver.len(), 1);
        assert_eq!(quarantine.len(), 2);
        assert_eq!(silver.len() + quarantine.len(), store.records().len());
        assert!(quarantine[0].reasons[0].starts_with("duplicate_of:slv_"));
        assert_eq!(
            quarantine[1].reasons,
            vec!["missing_entity", "bad_observed_at", "unknown_framework_ref"]
        );
        assert_eq!(silver[0].entity, "web-server-01");
        assert_eq!(silver[0].quality.completeness, 1.0);
        assert!(silver[0].quality.framework_mapped);
    }

    #[test]
    fn gold_gate_holds_thin_and_report_ready_needs_mapping() {
        let thin = json!({"entity": "e", "kind": "k",
                          "observed_at": "2026-12-25T00:00:00Z"});
        let unmapped = json!({"entity": "e2", "kind": "k",
                              "observed_at": "2026-12-25T00:00:00Z",
                              "attributes": {"a": 1}});
        let store = store_with(vec![good(), thin, unmapped]);
        let (silver, _) = to_silver(&store).unwrap();
        let (gold, held) = to_gold(&silver, "acme", DEFAULT_MIN_COMPLETENESS).unwrap();
        // thin completeness 0.6 meets the default bar exactly; raise it.
        let (gold_strict, held_strict) = to_gold(&silver, "acme", 0.61).unwrap();
        assert_eq!(gold.len(), 3);
        assert!(held.is_empty());
        assert_eq!(gold_strict.len(), 2);
        assert_eq!(held_strict.len(), 1);
        assert_eq!(held_strict[0].reason, "quality_gate");
        let mapped = gold.iter().find(|g| g.entity == "web-server-01").unwrap();
        assert!(mapped.report_ready);
        assert_eq!(
            mapped.lineage.silver_id.as_deref(),
            Some(silver[0].silver_id.as_str())
        );
        let unmapped_gold = gold.iter().find(|g| g.entity == "e2").unwrap();
        assert!(!unmapped_gold.report_ready);
        assert!(matches!(
            to_gold(&silver, "other", DEFAULT_MIN_COMPLETENESS),
            Err(MedallionError::TenantMismatchGold { .. })
        ));
    }

    #[test]
    fn rebuild_deterministic_and_emitters_carry_lineage() {
        let store = store_with(vec![good()]);
        assert_eq!(
            rebuild_hash(&store, "acme").unwrap(),
            rebuild_hash(&store, "acme").unwrap()
        );
        let (silver, _) = to_silver(&store).unwrap();
        let (gold, _) = to_gold(&silver, "acme", DEFAULT_MIN_COMPLETENESS).unwrap();
        let turtle = gold_to_turtle(&gold, "acme");
        assert!(turtle.contains("urn:medallion:tenant:acme"));
        assert!(turtle.contains(&gold[0].lineage.bronze_id));
        let docs = gold_to_hybrid_docs(&gold);
        assert_eq!(docs[0].doc_id, gold[0].gold_id);
        assert_eq!(docs[0].provenance.bronze_id, gold[0].lineage.bronze_id);
        let fragment = gold_to_living_fragment(&gold, "acme");
        assert!(fragment.contains("kind = \"sync\""));
        assert!(fragment.contains(&gold[0].lineage.bronze_id));
    }

    #[test]
    fn canonical_sorts_keys_at_every_depth() {
        let a = json!({"b": {"d": 1, "c": 2}, "a": [3, {"f": 1, "e": 2}]});
        assert_eq!(
            canonical(&a),
            "{\"a\":[3,{\"e\":2,\"f\":1}],\"b\":{\"c\":2,\"d\":1}}"
        );
    }
}

/// Quarantine gate v2 (bronze → silver): Rust port of the validated
/// Python reference implementation. See `src/quarantine.rs`,
/// `docs/RUST_PORT_SPEC.md` and `docs/THREAT_MODEL.md` in this crate.
pub mod quarantine;
