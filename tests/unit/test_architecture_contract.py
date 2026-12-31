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

    def test_workers_repointed_powers_are_the_resilience_authority(self) -> None:
        """0.3.4 re-pointing: the ladder/backoff powers delegate to
        daf-resilience — the [workers] gate rows must name the resilience
        proof files, and the worker's parity proofs must stay bound."""
        proofs = {
            b["clause"]: b["proof"]
            for b in contract().get("gates", {}).get("binding", [])
        }
        for clause in ("workers.retry_backoff", "workers.breaker_ladder"):
            assert proofs[clause].startswith("crates/daf-resilience/tests/"), (
                f"{clause} must point at the resilience authority: {proofs[clause]!r}"
            )
        for clause in (
            "resilience.worker_breaker_delegation",
            "resilience.worker_retry_delegation",
            "resilience.worker_class_delegation",
        ):
            assert proofs[clause].startswith(
                "crates/daf-messaging/tests/worker_pool.rs"
            ), (
                f"the worker parity proofs stay bound: {clause} = {proofs[clause]!r}"
            )


class TestResilienceClauses:
    """The [resilience] primitives contract: ONE authority per concept,
    machine-checked (bucket / retry / breaker)."""

    def test_resilience_clauses_are_bound(self) -> None:
        clauses = {
            b["clause"]
            for b in contract().get("gates", {}).get("binding", [])
        }
        required = {
            "resilience.bucket_invariants",
            "resilience.bucket_zero_forms",
            "resilience.backoff_bounds",
            "resilience.worker_backoff_byte_identity",
            "resilience.deadline_stops",
            "resilience.determinism_seeds",
            "resilience.fail_closed_configs",
            "resilience.breaker_transition_table",
            "resilience.half_open_single_probe",
            "resilience.loud_recovery",
            "resilience.payload_faults_never_feed",
            "resilience.breaker_fail_closed_configs",
            "resilience.breaker_loom",
            "resilience.token_bucket_mapping",
            "resilience.token_bucket_feature_gated",
            "resilience.soak",
            "resilience.worker_breaker_delegation",
            "resilience.worker_retry_delegation",
            "resilience.worker_class_delegation",
        }
        missing = required - clauses
        assert not missing, f"unbound resilience clauses: {sorted(missing)}"

    def test_resilience_semantics_are_pinned_loud(self) -> None:
        resilience = contract()["resilience"]
        assert resilience["crate"] == "daf-resilience", (
            "the primitives authority is its own leaf crate"
        )
        # The new leaf's declared version is the contract's version.
        crate_manifest = REPO / "crates/daf-resilience/Cargo.toml"
        version = tomllib.load(crate_manifest.open("rb"))["package"]["version"]
        assert resilience["version"] == version, (
            "the [resilience] contract version drifted from the crate manifest"
        )
        assert resilience["tokio_free_core"] is True
        assert resilience["sync_only"] is True
        assert resilience["forbid_unsafe"] is True
        assert resilience["policy_sized_no_default"] is True
        assert resilience["loud_transitions"] is True
        assert resilience["half_open_single_probe"] is True
        # ONE authority per concept — the three concepts name their types.
        one_authority = resilience["one_authority"]
        for authority in ("LeakyBucket", "RetryPolicy", "CircuitBreaker"):
            assert authority in one_authority, f"the authority names {authority!r}"
        # The consumer map names the three consumption lanes.
        consumer_map = resilience["consumer_map"]
        for lane in ("rate-limiter port", "RetryPolicy", "CircuitBreaker"):
            assert lane in consumer_map, f"the consumer map names {lane!r}"
        # The determinism convention: seeded SplitMix64 is the only randomness.
        assert "SplitMix64" in resilience["deterministic_jitter"], (
            "the suite's only-randomness convention is SplitMix64"
        )
        # The bucket mapping decision is evidenced (fixed-window limiter).
        mapping = resilience["directus_limiter_mapping"]
        assert "FIXED-WINDOW" in mapping, (
            "the probed fork semantics are named"
            " (the fork limiter is not a leaky bucket)"
        )
        assert "msBeforeNext" in mapping, "the retry_after mapping is named"
        assert "REQUESTS_EXCEEDED" in mapping, "the port's error semantics are named"
        assert "rate-limiter-flexible" in mapping, "the probed source is named"

    def test_resilience_crate_is_declared_in_the_workspace(self) -> None:
        ws = workspace()
        assert "crates/daf-resilience" in ws["workspace"]["members"], (
            "the resilience leaf is a workspace member"
        )
        dep = ws["workspace"]["dependencies"]["daf-resilience"]
        assert dep["version"] == contract()["resilience"]["version"], (
            "the workspace dependency pairing drifted from the contract version"
        )
        consumer_manifest = REPO / "crates/daf-messaging/Cargo.toml"
        declared = tomllib.load(consumer_manifest.open("rb"))
        assert "daf-resilience" in declared.get("dependencies", {}), (
            "daf-messaging (the refactored consumer) declares the authority"
        )


class TestUnhappyClauses:
    """The [unhappy] contract (2026-12-19): every discipline is bound to a
    named proving test, and the CI lanes that EXECUTE the feature-gated
    and flag-gated batteries actually exist — a battery that only compiles
    or only skips is a gap, not coverage."""

    def test_unhappy_clauses_are_bound(self) -> None:
        clauses = {
            b["clause"]
            for b in contract().get("gates", {}).get("binding", [])
        }
        required = {
            "unhappy.gate_wiring",
            "unhappy.http_router",
            "unhappy.ffi_boundary",
            "unhappy.cli_parity",
            "unhappy.crypto_tamper",
            "unhappy.messaging_frames",
            "unhappy.config_bounds",
            "unhappy.signed_subject",
            "unhappy.agents_registry",
            "unhappy.algorithm_range",
            "unhappy.runtime_entry",
            "unhappy.repository_cas",
            "unhappy.cache_facade",
            "unhappy.lock_contention",
            "unhappy.bounded_fuzz",
        }
        missing = required - clauses
        assert not missing, f"unbound unhappy-path clauses: {sorted(missing)}"

    def test_unhappy_gate_lanes_execute_in_ci(self) -> None:
        ci = (REPO / ".github" / "workflows" / "ci.yml").read_text()
        # Feature-gated batteries (loom models, token bucket) execute.
        assert "cargo test --workspace --all-features" in ci, (
            "the all-features test lane went missing: loom/token-bucket "
            "tests would compile under clippy but never execute"
        )
        # Flag-gated soak storms execute with every flag set.
        for flag in ("DAF_TLS_SOAK", "DAF_WORKERS_SOAK", "DAF_RESILIENCE_SOAK"):
            assert flag in ci, f"the soak lane lost {flag}: that storm only skips"

    def test_unhappy_semantics_are_pinned_loud(self) -> None:
        unhappy = contract()["unhappy"]
        for discipline in (
            "gate_wiring",
            "loom",
            "negative",
            "fuzz",
            "proptest",
            "soak",
            "contract",
            "closures",
        ):
            assert unhappy[discipline], f"[unhappy].{discipline} is an owned decision"
        assert "debug_assert is never the only guard" in unhappy["negative"]
        assert "cargo-fuzz" in unhappy["fuzz"], "the fuzz adopt-vs-build is recorded"
