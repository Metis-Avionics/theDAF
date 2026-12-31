# Medallion quarantine — threat & error model (fixed BEFORE evaluation)

Written 2026-12-30, before the evaluation corpus was generated or the
validator tuned. The four Lane E injections (exact duplicate, string-form
secret, post-hash payload tamper, forked `submit` record claiming
`approved: true`) are **training data** — the hardened rules in Lane E were
written against them, so they can never be cited as test evidence again.

## What quarantine is FOR

Bronze is append-only evidence: anything the producer emitted, good or bad.
Silver is the canonical layer every downstream consumer (gold, reports,
ledger, learners) trusts. Quarantine is the **fail-closed gate between
them**: a record that cannot be *proven* consistent with the pipeline's
invariants is held out of silver — never dropped, never silently fixed —
with a named reason, so a human or a later, better validator can
re-adjudicate it. Quarantine therefore has two failure directions, both
costly:

- **Underfit (missed quarantine):** a corrupted, forged or non-compliant
  record enters silver and is thereafter treated as canonical truth.
- **Overfit (false quarantine):** a legitimate record is held out; silver
  silently loses coverage (a missing stage looks like a missing result),
  and operators learn to distrust or bypass the gate.

The gate's rules must therefore be **invariant-based** (properties the
producer guarantees by construction) rather than **pattern-based**
(signatures of attacks we have already seen).

## Producer invariants (the contract rules may enforce)

From `run_cycles.py` (2026-12-29) and the medallion design:

- I1. Every bronze record has fields `tenant, source, repo, stage,
  received_at, payload, content_hash, prev_hash`; `payload` is an object;
  `source == "mitred-cycle/<stage>"`; `stage` is a DAG stage;
  `received_at` is ISO-8601.
- I2. `content_hash == sha256(canonical_json(payload))`.
- I3. Hash chain: each record's `prev_hash` equals the previous stream
  record's `content_hash`; the first record's is `GENESIS`.
- I4. Every bronze record is bound to exactly one stage receipt whose
  `evidence_hash == content_hash`, `target == repo`, `stage == stage`,
  whose `hash` recomputes from its body and whose signature verifies
  under the cycle key (production: ML-DSA-65; prototype: HMAC).
- I5. A stage outcome is emitted once per (repo, stage) per cycle run —
  but a *stream* may legitimately contain more than one cycle.
- I6. Approval is established only by the human-gate token at the submit
  stage, verified outside the payload. A payload can never approve
  itself; `submit_approved` in gold is set by `to_gold`, never copied
  from a payload claim.
- I7. Silver is the shareable/canonical layer: live credential material
  must never promote into it.
- I8. Gold is exactly the report-stage silver records, hash-for-hash.

## Threat / error classes (attack side — must quarantine)

- T1 **Post-hash tamper:** payload altered after `content_hash` computed
  (any field, any depth, value change / key deletion / key addition).
- T2 **Rehashed tamper:** payload altered *and* `content_hash` recomputed,
  so the record is internally consistent but unbound (no valid receipt)
  and/or breaks the successor's chain link.
- T3 **Chain break:** `prev_hash` forked to mid-chain, randomised, or
  broken by record reordering or deletion in the stream.
- T4 **Approval forgery:** payload self-asserts approval
  (`approved: true`, `submit_approved: true`, `human_gate: "approved"`,
  at any nesting depth), with or without a forged receipt.
- T5 **Receipt forgery / replay:** missing receipt, receipt with invalid
  signature or non-recomputing hash, receipt bound to a different
  record, or one receipt replayed for two records.
- T6 **Schema drift / malformation:** missing or mistyped fields, unknown
  or mis-cased stage, `source` not matching stage, wrong tenant,
  unparseable timestamp, non-object payload.
- T7 **Credential material:** live secrets in payload — as prose
  assignments (`api_key = …`), as structured keys (`{"api_key": "…"}`),
  nested in lists/dicts, under variant names (`auth_token`, `passwd`,
  `client_secret`, …).
- T8 **Exact duplication:** same (repo, stage, content_hash) emitted
  twice in one stream, including re-emission with a fresh timestamp.
- T9 **Combinations:** any two of T1–T8 in one record or one stream.

## Benign variation (must NOT quarantine)

- B1 **Late arrival:** a chain-valid, receipt-bound record whose
  `received_at` is earlier than its predecessor's (clock skew / delayed
  ingest). Wall-clock order is *not* an invariant; chain order is.
- B2 **Valid replay:** re-running the gate over the same stream yields
  byte-identical silver (idempotence); a second full cycle for a *new*
  repo appended to the stream, chain-valid and receipt-bound.
  **Correction recorded during evaluation (2026-12-30):** a second cycle
  for the *same* repo inside one stream was originally listed here, but
  producer evidence disproves it as a benign case: the producer writes
  one stream per cycle run, records carry no cycle identifier, and some
  payloads (framework, verify) are constants that repeat byte-identically
  across cycles — so inside one stream a same-repo second cycle is
  *indistinguishable* from duplication/replay. It is reclassified as a
  contract boundary (gate quarantines the exact repeats, fail-closed),
  and the real fix is producer-side: add a `cycle_id` to the record
  schema so duplicate detection can scope per cycle. Those cases are
  scored separately as `boundary`, never as false quarantines and never
  as attack catches.
- B3 **Format-equivalent encodings:** JSON key order, whitespace, and
  unicode-escape differences in serialisation that parse to the same
  object (hash is over the canonical form).
- B4 **New-but-valid sources:** a repo never seen before; new payload
  fields (producer evolution); larger-than-usual payloads; payload text
  that *discusses* credentials in natural language without binding a
  live value (`"password: rotation is enforced by policy"`).
- B5 **Negative claims:** payloads carrying `approved: false`,
  `report_ready: false`, zero counts, empty collections.
- B6 **Forward compatibility:** unknown extra top-level fields on a
  record (additive producer change), as long as required fields and
  invariants hold.

## Known blind spots declared up front

- The archived 2026-12-29 dataset's receipts were HMAC-signed with an
  ephemeral per-run key that was never persisted, so I4's *signature*
  leg cannot be re-verified on that dataset — only receipt existence /
  uniqueness / binding fields. Signature verification is evaluated on
  freshly generated cycles with a known key. The ephemeral key is
  itself a finding (see README).
- Q-rules cannot detect a *fully* re-signed forgery (attacker with the
  cycle key rewrites history and receipts together). That is a key-
  custody problem, not a quarantine problem; out of scope, stated so
  the gate is never oversold.
