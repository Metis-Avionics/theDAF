# theDAF licence enforcement — disclosed, by design

Licence enforcement for theDAF, built the disclosed way (Leo's
choice, 2026-12-30, replacing a declined covert design): signed
licence tokens, verified locally and offline, with the behaviour
written in plain language in the terms that ship with the code.
No hidden behaviour, no remote trigger, no phone-home, no data
involvement — enforcement gates *service start* only, and an
operator can always read and export their data.

## Pieces

| Piece | What it is | State |
|---|---|---|
| `crates/daf-licence` | The enforcement crate (design target: `theDAF/crates/daf-licence`). Readable claims (licensee, scope, expiry, grace), ML-DSA-65 signed via `daf-crypto`; verify locally/offline; states **valid → runs**, **expired-in-grace → runs with a loud logged warning**, **grace exhausted → declines to start** with an error naming the state and the renewal path. Plus pot-6 attestation evidence for deployments that present a valid licence. | Built; 13/13 tests, crate scope |
| `crates/daf-licence/LICENCE-TERMS.md` | The terms clause, in plain language, normal print, shipped with the code and embedded as `daf_licence::TERMS_TEXT`. | Written |
| `crates/daf-licence-issuer` | The licensor side: issuance CLI, hash-chained issuance ledger, payment-triggered automated issuance. | Built; 7/7 tests, crate scope — see [ISSUANCE.md](ISSUANCE.md) |
| `crates/directus-licence-harness` | The directus-rs startup licence gate as a runnable harness (identical `daf-licence` call sequence the in-tree integration uses). | Built; exercised in the demo |
| `demo/` | End-to-end run: keygen → manual issue → mock Stripe webhook issue → webhook replay → gate checks → ledger. | `run-demo.sh`; captured output in `demo-output.txt` |

## Issuance, in one paragraph

Leo issues a licence with the issuer CLI (§1 of
[ISSUANCE.md](ISSUANCE.md)): the ML-DSA-65 licensor key signs a
token; every issuance lands in the hash-chained ledger. Issuance
automates on payment: a verified Stripe webhook (x402 by design,
same core) carries a payment id that is the **idempotency key** —
a replayed webhook returns the original licence, never a second
one. Renewal is a new token. Revocation, stated plainly in
ISSUANCE.md §2: offline verification cannot recall a token, so the
design's real instruments are short terms and renewal refusal.
Chargeback/refund licence policy is **flagged as Leo's commercial
decision**, not decided here (ISSUANCE.md §4).

## Honest limits (also in the terms, §"The honest limit")

- theDAF is open code and the check is part of it: a determined
  operator can remove it. The enforcement's force is contractual
  and practical — support, updates, and attestation evidence are
  what a licensed deployment gets — and the design says so rather
  than pretending to be a lock.
- Attestation angle: `daf-licence::attest` produces the signed
  evidence the policy engine's pot-6 (ATTESTATION-ONLY) machinery
  consumes — a deployment that presented a valid licence can
  evidence it; one that removed the check cannot.
- directus-rs's own licence position is untouched by any of this:
  the gate tests *our* framework's enforcement in *our* port's
  harness. It does not change directus-rs's upstream licence
  (MSCL-1.0-GPL) position in any way.
- All keys in this pack are labelled prototype keys in file
  custody. Production licensor-key custody (OS keyring / HSM seam)
  is Leo's gate; no production key was generated.

## Open items belonging to the main brief

- The in-tree wiring of the gate into the directus-rs clone's
  `crates/api/src/main.rs` and the three-state *server* test
  (valid → serves; grace → serves with warning; exhausted →
  refuses) are the main licence-enforcement brief's deliverables;
  as of this extension the clone carries no licence seam, and the
  harness above stands in for the token-verification leg only.
- `DESIGN.md` (crate design in theDAF's shape) likewise belongs
  to the main brief.

## Placement

Pack-local prototype. Landing in theDAF follows the theDAF PR
route (lossy-labelled, no merges) when Leo directs it. Nothing in
this pack was pushed.
