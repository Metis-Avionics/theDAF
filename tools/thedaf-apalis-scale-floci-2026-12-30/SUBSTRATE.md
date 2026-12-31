# SUBSTRATE — positioning of the pool machinery

Pack: `thedaf-apalis-scale-floci-2026-12-30/`, 2026-12-30. Local only;
nothing pushed. Positioning per Leo's directive, 2026-12-30.

## The positioning (Leo's words, recorded)

The memory pool + process pool machinery in this pack is **the compute
orchestration substrate** — the layer everything integrates into down
the line. It is designed as a substrate, not as an application feature.

## What "substrate" obliges

1. **One owner of each concern.** The substrate owns scheduling,
   pooling (memory + process), admission and backpressure. Nothing
   above it re-implements those. A repo that needs jobs run, buffers
   bounded or load shed calls the substrate; it does not grow its own
   worker pool, its own queue, or its own shed logic.
2. **Stable internal API surface.** Consumers program against a small,
   versioned interface:
   - `submit(envelope) -> Admitted | Shed(typed)` — envelope carries
     tenant, lane, idempotency key, scope/policy identity; admission
     and shed decisions are made here and are unforgeable from payload
     (see CONCURRENCY-MODEL.md).
   - `acquire_buffer(size_class) -> Slot | PoolExhausted` — the only
     sanctioned way to hold job payload memory.
   - Tier selection (T0 async / T1 Rayon / T2 wgpu / T3 Polars, per
     SPEC.md §1) is declared on the job, executed by the substrate;
     backend provenance is returned on every result.
   - KPI emission (§5 of SPEC.md) is a substrate output, not a
     per-consumer afterthought.
3. **Versioned interface.** The envelope schema and the API above are
   versioned (`substrate v1`). Changes are additive within a version;
   a breaking change is a new version with a migration note, never a
   silent drift. Certificates/specs that bind substrate behaviour bind
   the version.
4. **Consumers, present and future.**
   - theDAF composition integrations (the daf-* pattern crates —
     daf-six today; daf-mql, daf-prv, daf-mitred per the big-daddy
     composition design) plug their callable surfaces in as substrate
     job types.
   - mitred's DAG stages (enumerate/assess/pentest/verify/quantify/
     report/submit) are substrate lanes; the DAG owns stage order and
     receipts, the substrate owns execution.
   - Future repos built on theDAF inherit the substrate by depending
     on theDAF; they do not bring their own orchestration.
5. **What the substrate is not.** Not a global CPU/GPU workload
   scheduler across machines (Leo's scope definition, 2026-12-29);
   not a replacement for daf-messaging's proven semantics — migration
   of any existing hand-rolled pool onto the substrate requires the
   differential proof SPEC.md §0.4 demands, per consumer, before the
   old path is retired.
6. **Placement.** Per the composition design, the substrate lands as
   theDAF integration-layer machinery (daf-runtime / a dedicated
   daf-substrate crate is the composition lane's call), with mitred's
   Apalis lanes (mitred-jobs, proven 2026-12-25 on Postgres 16.16) as
   the reference implementation of its semantics. This pack's demo/ and
   procpool/ crates are prototypes of that substrate, not new
   production crates.

## Migration candidates

See MIGRATION-INVENTORY.md — every place found in the current trees
where a repo hand-rolls worker/pool/queue logic. Inventory only;
no migration is authorised or performed by this pack.
