#!/usr/bin/env bash
# End-to-end prototype demo: keygen -> manual issuance -> mock Stripe
# webhook issuance (with replay) -> directus-rs licence gate.
# Everything runs locally; the Stripe event is a mock payload signed
# with a prototype webhook secret via the CLI's dev-sign-webhook
# test tooling. No live Stripe, no live endpoint.
set -euo pipefail

PACK="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$PACK/demo/work"
rm -rf "$WORK"
mkdir -p "$WORK"
export PATH="$HOME/.cargo/bin:$PATH"

ISSUER="$PACK/crates/daf-licence-issuer/target/debug/daf-licence-issuer"
HARNESS="$PACK/crates/directus-licence-harness/target/debug/directus-licence-harness"
SECRET="whsec_prototype_demo_secret"
KEY_ID="metis-licence-prototype-1"

echo "=== build ==="
cargo build --offline --manifest-path "$PACK/crates/daf-licence-issuer/Cargo.toml" 2>&1 | tail -1
cargo build --offline --manifest-path "$PACK/crates/directus-licence-harness/Cargo.toml" 2>&1 | tail -1

echo
echo "=== 1. licensor keygen (PROTOTYPE key, file custody) ==="
"$ISSUER" keygen --key-id "$KEY_ID" --out "$WORK/licensor.pkcs8" --pub-out "$WORK/licensor.pub.json"

echo
echo "=== 2. manual issuance (invoiced path) ==="
"$ISSUER" issue \
  --key "$WORK/licensor.pkcs8" --key-id "$KEY_ID" \
  --ledger "$WORK/issuance-ledger.jsonl" --token-dir "$WORK/tokens" \
  --licensee "Invoiced Customer Ltd" --scope directus-rs \
  --term-days 90 --grace-days 14 --channel manual \
  --out "$WORK/manual.token.json"

echo
echo "=== 3. manual token through the directus-rs licence gate ==="
"$HARNESS" --token "$WORK/manual.token.json" --pubkey "$WORK/licensor.pub.json"

echo
echo "=== 4. mock Stripe webhook -> automated issuance ==="
SIG="$("$ISSUER" dev-sign-webhook --secret "$SECRET" --payload "$PACK/demo/stripe-checkout-event.json")"
echo "Stripe-Signature: $SIG"
"$ISSUER" webhook \
  --key "$WORK/licensor.pkcs8" --key-id "$KEY_ID" \
  --ledger "$WORK/issuance-ledger.jsonl" --service-dir "$WORK/service" \
  --secret "$SECRET" --payload "$PACK/demo/stripe-checkout-event.json" \
  --signature "$SIG"

echo
echo "=== 5. the webhook-issued token through the directus-rs licence gate ==="
TOKEN="$(ls "$WORK"/service/outbox/*.token.json | head -1)"
echo "delivered token: $TOKEN"
"$HARNESS" --token "$TOKEN" --pubkey "$WORK/licensor.pub.json"

echo
echo "=== 6. webhook replay (Stripe retries the same delivery) ==="
"$ISSUER" webhook \
  --key "$WORK/licensor.pkcs8" --key-id "$KEY_ID" \
  --ledger "$WORK/issuance-ledger.jsonl" --service-dir "$WORK/service" \
  --secret "$SECRET" --payload "$PACK/demo/stripe-checkout-event.json" \
  --signature "$SIG"

echo
echo "=== 7. issuance ledger (hash chain verified on open) ==="
"$ISSUER" ledger --ledger "$WORK/issuance-ledger.jsonl"

echo
echo "=== demo complete ==="
