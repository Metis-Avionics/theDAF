//! Loom permutation models for the pool's in-parent concurrency seams
//! (slot acquire/release accounting, per-tenant quota counters,
//! restart bookkeeping). Compiled ONLY under `--cfg loom`; a normal
//! `cargo test` builds this file as empty.
//!
//! Run:
//!   RUSTFLAGS="--cfg loom" cargo test --test loom_models --release
//!
//! The models exercise `procpool::accounting::Accounting` — the same
//! code the pool runs (it swaps std::sync for loom::sync under the
//! cfg). Invariants asserted at the end of every permutation, i.e.
//! under EVERY interleaving loom explores:
//!   * slots_in_use never exceeds the slot bound and returns to 0;
//!   * per-tenant in-flight never exceeds quota while jobs hold it;
//!   * inflight_total returns to 0 (no leaked registrations);
//!   * restart bookkeeping: total restarts == attempts recorded, and
//!     live_slots == slots - retired slots, never negative.
#![cfg(loom)]

use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::thread;
use procpool::accounting::{Accounting, Bounds, Shed};
use std::sync::Arc;


/// Bounded exploration: unbounded loom permutation space over a
/// HashMap-backed mutex state explodes combinatorially (an unbounded
/// run consumed >2 h CPU without finishing — recorded in
/// PROCPOOL.md). A preemption bound of 3 keeps every interleaving
/// that involves up to 3 thread preemptions, which covers the race
/// windows these invariants live in (each critical section here is a
/// single mutex acquisition, so any accounting race manifests within
/// a small number of preemptions).
fn bounded_model<F: Fn() + Sync + Send + 'static>(f: F) {
    let mut b = loom::model::Builder::new();
    b.preemption_bound = Some(3);
    b.check(f);
}

fn bounds() -> Bounds {
    Bounds {
        slots: 2,
        per_tenant_quota: 2,
        max_inflight: 4,
        max_restarts_per_slot: 1,
    }
}

/// Slot acquire/release + quota: 3 threads contend for 2 slots under a
/// per-tenant quota of 2. A thread that observes itself holding a slot
/// asserts the global slot count is within bound at that moment.
#[test]
fn loom_slot_and_quota_accounting_never_exceeds_bounds() {
    bounded_model(|| {
        let acct = Arc::new(Accounting::new(bounds()));
        let held = Arc::new(AtomicUsize::new(0));
        let mut joins = Vec::new();
        for t in 0..3 {
            let acct = Arc::clone(&acct);
            let held = Arc::clone(&held);
            joins.push(thread::spawn(move || {
                let tenant = format!("tenant-{}", t % 2);
                if acct.admit(&tenant, false).is_ok() {
                    if acct.try_take_slot() {
                        let now = held.fetch_add(1, Ordering::SeqCst) + 1;
                        assert!(now <= 2, "slots_in_use exceeded slot bound");
                        held.fetch_sub(1, Ordering::SeqCst);
                        acct.give_back_slot();
                    }
                    acct.release(&tenant);
                }
            }));
        }
        for j in joins {
            j.join().unwrap();
        }
        let snap = acct.snapshot();
        assert_eq!(snap.slots_in_use, 0, "slot leaked");
        assert_eq!(snap.inflight_total, 0, "in-flight registration leaked");
    });
}

/// Quota race: two threads of the SAME tenant race to admit under a
/// quota of 2 while a third holds one registration. The quota bounds
/// CONCURRENT in-flight jobs, so the invariant is on the concurrent
/// count, asserted at the moment each racer holds its registration:
/// it may never exceed 2 in any interleaving. (An earlier version of
/// this model counted cumulative admits and loom correctly flagged
/// it: sequential admit/release cycles may legitimately exceed the
/// quota cumulatively. The model was wrong, not the accounting.)
#[test]
fn loom_tenant_quota_race_admits_at_most_quota() {
    bounded_model(|| {
        let acct = Arc::new(Accounting::new(bounds()));
        assert_eq!(acct.admit("same-tenant", false), Ok(()));
        let concurrent = Arc::new(AtomicUsize::new(1)); // the holder above
        let mut joins = Vec::new();
        for _ in 0..2 {
            let acct = Arc::clone(&acct);
            let concurrent = Arc::clone(&concurrent);
            joins.push(thread::spawn(move || {
                if acct.admit("same-tenant", false).is_ok() {
                    let now = concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                    assert!(now <= 2, "tenant exceeded quota under race");
                    concurrent.fetch_sub(1, Ordering::SeqCst);
                    acct.release("same-tenant");
                }
            }));
        }
        for j in joins {
            j.join().unwrap();
        }
        acct.release("same-tenant");
        assert_eq!(acct.snapshot().inflight_total, 0);
    });
}

/// Restart bookkeeping: two threads race restarting the same slot with
/// a per-slot cap of 1. Exactly one may restart it; the second retires
/// it. live_slots must end at exactly slots-1 and total_restarts at 2,
/// in every interleaving.
#[test]
fn loom_restart_bookkeeping_retires_slot_exactly_once() {
    bounded_model(|| {
        let acct = Arc::new(Accounting::new(bounds()));
        let mut joins = Vec::new();
        for _ in 0..2 {
            let acct = Arc::clone(&acct);
            joins.push(thread::spawn(move || {
                acct.note_restart(0);
            }));
        }
        for j in joins {
            j.join().unwrap();
        }
        let snap = acct.snapshot();
        assert_eq!(snap.total_restarts, 2);
        assert_eq!(
            snap.live_slots, 1,
            "slot must be retired exactly once (2 slots - 1 retired)"
        );
    });
}

/// Shed typing under contention: when the global bound is full, every
/// further admit is the typed QueueFull shed — never a panic, never a
/// silent success.
#[test]
fn loom_full_pool_sheds_typed_never_panics() {
    bounded_model(|| {
        let acct = Arc::new(Accounting::new(Bounds {
            slots: 1,
            per_tenant_quota: 100,
            max_inflight: 1,
            max_restarts_per_slot: 0,
        }));
        assert_eq!(acct.admit("a", false), Ok(()));
        let acct2 = Arc::clone(&acct);
        let j = thread::spawn(move || acct2.admit("b", false));
        assert_eq!(j.join().unwrap(), Err(Shed::QueueFull));
        acct.release("a");
        assert_eq!(acct.snapshot().inflight_total, 0);
    });
}
