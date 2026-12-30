//! Slot / quota / restart accounting — the pool's in-parent concurrency seam.
//!
//! This module is written against `std::sync` normally and against
//! `loom::sync` when built with `--cfg loom`, so the exact code the pool
//! runs in production is the code loom model-checks (see
//! `tests/loom_models.rs`). One mutex guards all counters: every
//! check-and-mutate sequence (quota check + slot take, restart check +
//! restart count) is atomic, so no interleaving can split a decision
//! from the state it was decided on.

#[cfg(loom)]
use loom::sync::Mutex;
#[cfg(not(loom))]
use std::sync::Mutex;

use std::collections::HashMap;

/// Immutable pool bounds. Set at construction; changing them requires a
/// restart (mirrors SPEC §2: capacity is configuration, not discovered).
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    /// Global process cap: max worker slots that may exist at once.
    pub slots: usize,
    /// Max in-flight (running + waiting) jobs per tenant.
    pub per_tenant_quota: usize,
    /// Max in-flight jobs across all tenants.
    pub max_inflight: usize,
    /// Max restarts per worker slot before the slot is retired.
    pub max_restarts_per_slot: u32,
}

#[derive(Debug, Default)]
struct State {
    slots_in_use: usize,
    inflight_total: usize,
    per_tenant: HashMap<String, usize>,
    restarts_per_slot: HashMap<u32, u32>,
    live_slots: usize,
}

/// Why an admission attempt was refused. Typed, never a panic or a
/// silent drop (SPEC §0.5 / §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shed {
    /// Tenant is at its per-tenant in-flight quota.
    TenantQuota,
    /// Global in-flight bound (lane queue bound) reached.
    QueueFull,
    /// No worker slot could be acquired within the bounded wait.
    PoolExhausted,
    /// All worker slots retired / pool shut down.
    LaneClosed,
}

pub struct Accounting {
    bounds: Bounds,
    state: Mutex<State>,
}

impl Accounting {
    pub fn new(bounds: Bounds) -> Self {
        let mut st = State::default();
        st.live_slots = bounds.slots;
        Accounting {
            bounds,
            state: Mutex::new(st),
        }
    }

    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// Atomically check quota + global bound and register one in-flight
    /// job for `tenant`. Admin envelopes (issued only by the admission
    /// layer, see `crate::Admission`) are exempt from the per-tenant
    /// quota but never from the global bound.
    pub fn admit(&self, tenant: &str, admin: bool) -> Result<(), Shed> {
        let mut st = self.state.lock().unwrap();
        if st.live_slots == 0 {
            return Err(Shed::LaneClosed);
        }
        if st.inflight_total >= self.bounds.max_inflight {
            return Err(Shed::QueueFull);
        }
        if !admin {
            let n = st.per_tenant.get(tenant).copied().unwrap_or(0);
            if n >= self.bounds.per_tenant_quota {
                return Err(Shed::TenantQuota);
            }
        }
        st.inflight_total += 1;
        *st.per_tenant.entry(tenant.to_string()).or_insert(0) += 1;
        Ok(())
    }

    /// Release one in-flight registration. Must be called exactly once
    /// per successful `admit` (the pool enforces this by construction:
    /// the registration is owned by the job's execution guard).
    pub fn release(&self, tenant: &str) {
        let mut st = self.state.lock().unwrap();
        debug_assert!(st.inflight_total > 0);
        st.inflight_total = st.inflight_total.saturating_sub(1);
        if let Some(n) = st.per_tenant.get_mut(tenant) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                st.per_tenant.remove(tenant);
            }
        }
    }

    /// Take a worker slot for a job about to run. Returns false when all
    /// slots are busy (caller then waits bounded or sheds).
    pub fn try_take_slot(&self) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.slots_in_use < self.bounds.slots && st.live_slots > 0 {
            st.slots_in_use += 1;
            true
        } else {
            false
        }
    }

    pub fn give_back_slot(&self) {
        let mut st = self.state.lock().unwrap();
        debug_assert!(st.slots_in_use > 0);
        st.slots_in_use = st.slots_in_use.saturating_sub(1);
    }

    /// Record a restart of worker slot `slot`. Returns true if the slot
    /// may be restarted (still under its cap); false means the slot is
    /// retired and `live_slots` is decremented.
    pub fn note_restart(&self, slot: u32) -> bool {
        let mut st = self.state.lock().unwrap();
        let n = {
            let e = st.restarts_per_slot.entry(slot).or_insert(0);
            *e += 1;
            *e
        };
        if n > self.bounds.max_restarts_per_slot {
            st.live_slots = st.live_slots.saturating_sub(1);
            false
        } else {
            true
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.state.lock().unwrap();
        Snapshot {
            slots_in_use: st.slots_in_use,
            inflight_total: st.inflight_total,
            live_slots: st.live_slots,
            total_restarts: st.restarts_per_slot.values().sum(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub slots_in_use: usize,
    pub inflight_total: usize,
    pub live_slots: usize,
    pub total_restarts: u32,
}
