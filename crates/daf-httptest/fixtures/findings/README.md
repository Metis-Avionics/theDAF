# fixtures/findings — golden shapes for the emission + validator battery

Provenance (honesty-first):

| File | Provenance |
|---|---|
| `zap-report-sample.json` | AUTHORED here (2026-12-16): a synthetic ZAP report in the exact report-JSON shape the ZAP baseline action emits (`site[].alerts[]`), with one instance-carrying alert (cweid + solution) and one hygiene alert — the emission mapping's positive vector. |
| `nuclei-sample.jsonl` | AUTHORED here (2026-12-16): two result lines covering the classification keys (cwe-id, capec-id), the top-level + classification `reference` arrays with an `attack.mitre.org` technique URL (and one attacker-side lookalike that must NOT map), and matched-at + curl-command. |
| `sqlmap-sample-confirm.txt` | AUTHORED here (2026-12-16): a batch-log extract with ONE confirmed technique block (Parameter/Type/Title/Payload + target URL) — the confirmed-injection floors-at-high vector. |
| `sqlmap-sample-empty.txt` | AUTHORED here (2026-12-16): the honest no-database outcome extract (probes refused; "all tested parameters do not appear to be injectable") — normalizes to an EMPTY observations array by construction. |
| `findings-invalid.json` | Copied BYTE-FAITHFUL from mitred (`/home/mint/Downloads/mitred/fixtures/scanning/findings-invalid.json`, 2026-12-16) — the loud-rejection negative (v0 schema, every field malformed). Do not edit; fix upstream and re-copy. |

The SCHEMA of record is the crate's `.scanning/findings-schema.json`
(byte-faithful to mitred's committed copy; see the crate README for the
sha256 provenance row). These fixtures demonstrate shape behavior; they do
not replace the schema.
