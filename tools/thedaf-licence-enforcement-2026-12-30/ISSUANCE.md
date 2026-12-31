# Issuance: how a licence key comes to exist, and how payment automates it

This document is the licensor side of `daf-licence`. The main pack
README covers the deployment side (the token, the three enforcement
states, the terms clause). This one answers Leo's two questions:
*how do I issue a licence key in the first place*, and *can
issuance automate on payment* — yes, and the prototype below does
it end to end.

Code: `crates/daf-licence-issuer` (library + CLI). It issues
through the same `daf-licence` API a deployment verifies with, so
what the issuer signs is exactly what the gate checks.

## 1. Issuing a licence by hand

The manual path is the invoiced / offline path, and the fallback
for everything else:

```
daf-licence-issuer keygen  --key-id metis-licence-2026-1 \
    --out licensor.pkcs8 --pub-out licensor.pub.json      # once
daf-licence-issuer issue   --key licensor.pkcs8 --key-id metis-licence-2026-1 \
    --ledger issuance-ledger.jsonl --token-dir tokens/ \
    --licensee "Example Council" --scope directus-rs \
    --term-days 365 --grace-days 30 --channel manual \
    --out example-council.token.json
```

`issue` does four things, in order: builds the readable claims
(licensee, scope, issue instant, expiry = issue + term, grace),
signs them with the licensor key (ML-DSA-65, via `daf-crypto` —
the estate's own primitive), appends the issuance to the ledger,
and writes the token file. The token file is what the buyer
receives and holds.

### The signing key and its custody

The keypair is an ML-DSA-65 `SigningKeypair` from `daf-crypto`,
serialized as PKCS#8 v1. Custody, in the estate's usual shape:

- **This prototype:** `keygen` writes a file key, and labels it a
  prototype key in its output, in the public-key record, and in
  this document. File custody is for prototype and test use.
- **Production:** the key belongs in the estate's existing custody
  seam — OS keyring / HSM, the same seam the policy signers use —
  with the issuer loading a key *handle*, not key bytes. Putting a
  production licensor key into custody is **Leo's gate**; nothing
  in this pack generates or stores one.

The public half is not secret: deployments ship with (or are
configured with) the licensor public key record (`key_id`,
algorithm, public key, SHA-256 fingerprint). A token names the key
id that signed it (`issuer_key_id` in the claims, the fingerprint
checked at verification), so keys can rotate without ambiguity
about which key issued what.

### The issuance ledger

Append-only JSONL, hash-chained — the maintenance-ledger pattern
from the policy programme applied to issuance. Each record binds:
sequence number, licence id, licensee, scope, issued/expiry
instants, grace, the **payment id** (when payment-triggered), the
channel (`manual` / `stripe` / `x402`), the issuing key id, the
SHA-256 of the delivered token document, and the previous record's
hash. The ledger is **re-verified on every open**: an edited or
missing entry breaks the chain and the issuer refuses to issue on
top of a suspect record (test:
`tampered_ledger_refuses_to_open`).

The ledger is the answer to "what have we issued, to whom, against
which payment" — and, in the key-compromise playbook below, the
list of exactly which licences a key ever signed.

## 2. Renewal and revocation — stated plainly

**Renewal = a new token.** Same licensee and scope, new term,
issued through the same paths (manual or payment). The old token
is never edited — it can't be, its claims are signed — and the
ledger gains a new entry. A renewal issued before expiry simply
supersedes: the deployment swaps one file.

**Revocation does not exist in the cryptographic sense, and this
design does not pretend otherwise.** Verification is offline by
deliberate design (no phone-home is a headline term of the
licence), so there is no channel by which a token, once issued,
can be recalled before its expiry. Anyone who tells you their
offline licence can be revoked is selling something.

What exists instead, and is honestly effective:

- **Short terms.** The practical revocation horizon is the term
  length. A licence you might need to end is a licence to issue
  for 30–90 days, not a year. Expiry does the work, on a schedule
  known to both sides from the day the token was issued.
- **Renewal refusal.** Ending a commercial relationship = not
  issuing the next token. The current token runs to its expiry
  (plus its disclosed grace), and then enforcement — the licensee's
  own copy of the check, under terms they accepted — declines to
  start the service. Their data remains readable and exportable
  throughout; that is in the terms and in the refusal error text.
- **Key-id retirement** (for compromise, §4): a release can stop
  trusting a retired key id, which ends *all* tokens under it at
  the deployment's next update — the blunt instrument, reserved
  for the case it exists for.

## 3. Automated issuance on payment

### The Stripe rail (prototyped end to end)

```
buyer pays (Stripe Checkout, created by us with licence
metadata on the payment object: licensee, scope, term_days,
grace_days — set at checkout creation, never from buyer input)
        │
        ▼
Stripe webhook ──► verify Stripe-Signature (HMAC-SHA256 over
                   "timestamp.payload", ±300 s window,
                   constant-time compare) — unverified = refused,
                   no state touched
        │
        ▼
extract payment id (= checkout session's payment_intent)
        │  payment id IS the idempotency key
        ▼
issue_idempotent ──► ledger already holds this payment id?
                   ├─ yes → return the ORIGINAL token
                   │        (webhook replay / Stripe retry:
                   │         no second licence, no new entry)
                   └─ no  → sign token → append ledger entry
                            bound to the payment id → write
                            token to the delivery outbox
        │
        ▼
delivery: token + delivery note in the outbox (prototype
surface; production: email / account download — the token file
is the deliverable either way)
```

Prototype evidence (this run): a mock `checkout.session.completed`
event, signed exactly as Stripe signs, processed by
`daf-licence-issuer webhook` — token issued, ledger entry bound to
`pi_prototype_123`, delivered to the outbox, and the delivered
token passes the directus-rs licence gate; the same webhook
replayed returns the original licence with no new entry.
Integration tests: `mock_webhook_issues_a_token_that_verifies`,
`replayed_webhook_does_not_issue_twice`,
`forged_signature_is_refused_before_any_state_is_touched`.
Captured run: `demo/run-demo.sh` → `demo/demo-output.txt`.

Production deltas, named: the webhook core
(`process_stripe_webhook`) is transport-free — a production
deployment wraps it in the HTTPS endpoint Stripe posts to, with
the endpoint secret from the custody seam; and terms mapping
should key off Stripe price ids server-side rather than checkout
metadata (the prototype's metadata is set by our own checkout
creation, so it is not buyer-controlled, but price-id mapping is
the stronger shape and the code's doc comment says so).

### The x402 rail (design; same core)

Per Leo's 2026-12-27 directive, x402 is the agent/API revenue rail
beside card sales. It reaches issuance at exactly one point of
difference: instead of a webhook, the x402 seller-side machinery
verifies a payment proof and yields a payment id. From there the
flow is *the same code* — payment id as idempotency key,
`issue_idempotent`, ledger entry with `channel: "x402"`, token
delivered. Payment buys the licence product purchased; it never
buys scope or terms beyond it (the x402 gate rule from December
stands). The x402 front end is design-level here because the
estate's x402 machinery is itself prototype-scope (seller-side
mock, December) — wiring a prototype front end to a prototype
issuer would evidence nothing the Stripe rail doesn't.

## 4. Failure modes

**Payment succeeds, issuance fails.** The dangerous silent state
in any automated licensing — designed against explicitly:

- Any issuance failure after a verified payment is appended to
  `issuance-failures.jsonl` naming the payment id, the event, and
  `PAID_BUT_UNISSUED`, and returned as an error. The CLI exits 4
  (a distinct code for exactly this state). A production endpoint
  answers the webhook non-2xx, so Stripe retries — and the retry
  is safe because issuance is idempotent on the payment id.
- The recovery action is always the same and is written in the
  failure record: *retry issuance for this payment id; do not
  re-charge.* Manual `issue --payment-id <id>` performs it.
- Test: `paid_but_unissuable_records_an_alert_and_errors`
  (delivery surface sabotaged → error + alert record, no silent
  drop).

**Chargebacks and refunds — FLAGGED, not decided.** What happens
to a licence whose payment is later refunded or charged back is a
commercial decision for Leo, and this pack does not make it. The
options the machinery supports, for the record:

- *Licence runs to expiry* (treat as a cost of chargeback fraud;
  simplest, no action exists to take — recall §2: there is no
  recall mechanism to use anyway);
- *No renewal + support ends* at the chargeback (the default
  effect of doing nothing at the next term boundary);
- *Shorten future terms* for the affected segment.

Note the honest constraint the decision operates under: because
verification is offline, *no* option reaches into a running
deployment mid-term. Any policy Leo sets is a policy about
renewals and terms, not about switches — there is no switch.

**Licensor key compromise.** Playbook:

1. Generate the successor key under a **new key id** (custody seam,
   Leo's gate as always).
2. The ledger enumerates every licence the compromised key ever
   signed — that list is exact, because issuance without a ledger
   entry does not exist in this design.
3. Re-issue live licences under the new key id (buyers swap one
   file; terms and expiry can be carried over or extended as a
   goodwill decision — Leo's call, not this pack's).
4. Ship a release that stops trusting the retired key id.
   Deployments that update refuse old-key tokens; deployments
   that never update keep verifying them until expiry — the same
   offline limit as §2, stated rather than hidden. Short terms
   bound the exposure, which is the other reason §2 recommends
   them.
5. The token format already carries what this needs: `issuer_key_id`
   in the claims and the licensor fingerprint checked at
   verification, so old-key tokens phase out at renewal even
   without step 4.

## 5. Scope of this extension

- `daf-licence`: 13/13 tests, crate scope (token, enforcement
  states, attestation — completed under this extension because the
  issuer stands on them).
- `daf-licence-issuer`: 2/2 ledger unit tests + 5/5 payment-flow
  integration tests, crate scope. Clippy clean on all three pack
  crates; `cargo fmt` applied.
- `directus-licence-harness`: the gate code path (load → verify →
  evaluate for the `directus-rs` scope → go/no-go), run against
  both the manually issued and the webhook-issued token in the
  demo. **Gap, stated plainly:** the directus-rs clone carries no
  licence seam in `crates/api/src/main.rs` as of this run — the
  in-tree wiring and the three-state *server* test belong to the
  main licence-enforcement brief; this harness proves the issued
  token passes the identical gate call sequence, and does not
  claim the clone's binary contains the gate yet.
- All keys in this pack are labelled prototype keys in file
  custody. No production key exists, none was generated.
- Nothing was pushed or merged by this extension; the pack is
  local. Placement into theDAF (as `crates/daf-licence` +
  `crates/daf-licence-issuer`) follows the theDAF PR route when
  Leo directs it.
