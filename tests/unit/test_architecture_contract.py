"""Machine check for `theDAF.toml` — the architectural contract.

The contract file is the SOURCE OF TRUTH; this module makes its claims
machine-checked rather than aspirational:

1. `[spec].version` must equal the workspace `[workspace.package].version`.
2. Every `[[gates.binding]]` proof must name a real file. Proofs written in
   the strict form `<path>: <test_name>[ + <test_name>]*` additionally must
   name real tests (each identifier must occur as `fn <ident>` in that file).
   Legacy prose proofs (the pre-TLS bindings) are checked at file level and
   are migrated to the strict form as their crates are touched.
3. The `[tls]` pin table must match the workspace `Cargo.toml` dependency
   declarations exactly — a pin that drifts from the manifest fails here,
   not at publish time.

Run: `pytest tests/unit/test_architecture_contract.py` (part of the pytest
gate battery; a breach is a loud failure, not an option).
"""

import re
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

IDENT = re.compile(r"^[a-z_][a-z0-9_]*$")
STRICT_PROOF = re.compile(r"^[a-z_][a-z0-9_]*(\s*\+\s*[a-z_][a-z0-9_]*)*$")


def load_toml(path: Path) -> dict:
    with path.open("rb") as fh:
        return tomllib.load(fh)


def contract() -> dict:
    return load_toml(REPO / "theDAF.toml")


def workspace() -> dict:
    return load_toml(REPO / "Cargo.toml")


def proof_target(proof: str) -> tuple[Path, str]:
    """`<repo-relative path>: <prose or ident list>` → (path, after-colon)."""
    path, sep, rest = proof.partition(":")
    assert sep, f"proof must be `<path>: <target>`: {proof!r}"
    return (REPO / path.strip()), rest


def declared_tests(after: str, source: str) -> list[str]:
    """Strict-form identifiers that must exist as `fn <ident>` in `source`."""
    names = [t.strip() for t in after.split("+")]
    return [n for n in names if IDENT.match(n) and f"fn {n}" in source]


class TestVersionSync:
    def test_spec_version_matches_the_workspace(self) -> None:
        spec = contract()["spec"]
        ws = workspace()["workspace"]["package"]
        assert spec["version"] == ws["version"], (
            "the contract version and the shipped version drifted:"
            f" theDAF.toml [spec].version={spec['version']!r} vs"
            f" Cargo.toml [workspace.package].version={ws['version']!r}"
        )


class TestGateBindings:
    def test_every_proof_names_a_real_file(self) -> None:
        bindings = contract().get("gates", {}).get("binding", [])
        assert len(bindings) >= 20, "the contract's gate table went missing"
        for binding in bindings:
            path, _ = proof_target(binding["proof"])
            assert path.exists(), (
                f"gate {binding['clause']!r} names a missing file: {path}"
            )

    def test_strict_proofs_name_real_tests(self) -> None:
        for binding in contract().get("gates", {}).get("binding", []):
            path, after = proof_target(binding["proof"])
            if not STRICT_PROOF.match(after.strip()):
                continue  # legacy prose proof — file-level check above
            source = path.read_text()
            for name in after.strip().split("+"):
                name = name.strip()
                assert IDENT.match(name), (
                    f"gate {binding['clause']!r}: malformed test name {name!r}"
                )
                assert f"fn {name}" in source, (
                    f"gate {binding['clause']!r} names a test that does not"
                    f" exist: fn {name} in {path}"
                )

    def test_tls_clauses_are_bound(self) -> None:
        clauses = {
            b["clause"]
            for b in contract().get("gates", {}).get("binding", [])
        }
        required = {
            "tls.tls13_only",
            "tls.hybrid_first",
            "tls.internal_mtls",
            "tls.client_cert_required",
            "tls.ml_dsa_chain_verify",
            "tls.tamper_over_fabric",
            "tls.fabric_profile",
            "tls.fabric_connector_mtls",
            "tls.identity_codec_proptest",
        }
        missing = required - clauses
        assert not missing, f"unbound TLS clauses: {sorted(missing)}"


class TestTlsPins:
    """The [tls] pin table and the workspace manifest must not drift."""

    def test_tls_pins_match_the_workspace_manifest(self) -> None:
        tls = contract()["tls"]
        deps = workspace()["workspace"]["dependencies"]

        def pin(dep: str) -> str:
            return deps[dep]["version"] if isinstance(deps[dep], dict) else deps[dep]

        pairs = {
            "rustls_pin": "rustls",
            "aws_lc_rs_pin": "aws-lc-rs",
            "rustls_pki_types_pin": "rustls-pki-types",
            "rcgen_pin": "rcgen",
            "tokio_rustls_pin": "tokio-rustls",
            "base64_pin": "base64",
        }
        for clause, dep in pairs.items():
            expected = tls[clause]
            actual = pin(dep)
            assert str(actual) == str(expected), (
                f"theDAF.toml [{clause}]={expected!r} vs Cargo.toml"
                f" {dep}={actual!r} — a TLS pin drifted from its manifest"
            )

    def test_tls_semantics_are_pinned_loud(self) -> None:
        tls = contract()["tls"]
        assert (
            tls["stable_line"] is True
        ), "a dev pin was taken without an owner decision"
        assert tls["tls13_only"] is True
        assert tls["tls12_feature_compiled_out"] is True
        assert tls["hybrid_kx"] == "X25519MLKEM768"
        assert tls["hybrid_first"] is True
        assert tls["internal_mtls"] is True
        assert tls["client_cert_required"] is True
        assert tls["cert_material_owner"].startswith("daf-crypto")
        assert tls["transport_wiring_owner"].startswith("daf-http")
        # The dev-pin deviation ledger: a dev pin must be loudly marked here
        # AND in the CHANGELOG; stable_line=True means today's ledger is
        # empty-by-proof.
        assert tls["fips_deferral"], "the FIPS posture must be an owned decision"


class TestWorkersClauses:
    """The [workers] substrate contract: the ruling is machine-checked."""

    def test_workers_clauses_are_bound(self) -> None:
        clauses = {
            b["clause"]
            for b in contract().get("gates", {}).get("binding", [])
        }
        required = {
            "workers.substrate_rule",
            "workers.inbox_outbox",
            "workers.body_at_rest",
            "workers.topic_grammar",
            "workers.deadline_field",
            "workers.retry_backoff",
            "workers.dead_letter",
            "workers.breaker_ladder",
            "workers.timeout_typed",
            "workers.worker_trait",
            "workers.generation_hook",
            "workers.transport_tripwire",
            "workers.unsealed_dispatch_compile_fail",
            "workers.proptest",
            "workers.loom_pool_model",
            "workers.soak",
        }
        missing = required - clauses
        assert not missing, f"unbound worker-substrate clauses: {sorted(missing)}"

    def test_workers_semantics_are_pinned_loud(self) -> None:
        workers = contract()["workers"]
        assert workers["crate_owner"].startswith("daf-messaging"), (
            "the worker substrate is owned by daf-messaging, not a new queue"
        )
        # The ruling verbatim: daf-messaging where Node workers ran — every
        # Node domain maps onto a topic lane, none onto a bespoke queue.
        for lane in ("schedule.", "flow.", "mail.send", "export."):
            assert lane in workers["substrate_rule"], (
                f"the substrate rule must map {lane!r}"
            )
        # The Inbox/Outbox spec verbatim: at-least-once + idempotent consume
        # keyed (producer, job_id).
        assert "at-least-once" in workers["inbox_outbox"]
        assert "(producer, job_id)" in workers["inbox_outbox"]
        # The body at rest is SEALED — the Inbox guarantee ties to the fabric.
        assert "sealed" in workers["body_at_rest"]
        assert workers["version"] == workspace()["workspace"]["package"]["version"], (
            "the [workers] contract version drifted from the shipped version"
        )
