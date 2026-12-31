//! `daf-six` — the thesix-facing integration crate of the Data Access
//! Factory: the one workspace crate that defines DAF's surface over
//! `thesix`, so the foundation (`daf-core`) carries no `thesix` dependency
//! at all (F-1, full move — Leo's decision, 2026-12-31).
//!
//! Defined here, not re-exported:
//!
//! * [`Generation`] — the cache-generation wrapper (`Missing | Valid(thesix::Generation)`);
//! * [`DafCache`] / [`DafCacheValue`] — the native cache alias and its value enum;
//! * [`cache_context`] / [`native_cache`] — the internal identity framing and the
//!   L0..L5 ladder builder;
//! * [`DafCacheExt`] — `daf_get`/`daf_set`/`daf_remove`/`daf_invalidate` plus the
//!   generation control plane, with thesix's miss sentinel mapped to `Ok(None)`;
//! * [`MokaCache`] / [`PostgresCache`] — the user-selected `thesix::CacheTier`
//!   rungs DAF provides (thesix does not implement those backends natively);
//! * [`CacheError`] with the `From<thesix::CacheError>` mapping defined in
//!   this crate, where the orphan rule permits it.
//!
//! `daf-core` depends on this crate and re-exports every name above, so
//! existing `daf_core::…` paths keep working; new code should import the
//! cache surface from `daf_six` directly. There is deliberately no second
//! definition of anything in either crate — a façade that redefines is a
//! fork that drifts, and a foundation that wraps its integration layer is
//! the same drift wearing a different hat.

// The moved tier impls carry daf-core's pinned-assertion style (asserts on
// constants as compile-time contract markers); daf-core homes the same
// allow at its root, and the moved code keeps the posture it was written
// against.
#![allow(clippy::assertions_on_constants)]

mod cache;
mod generation;

pub use cache::{
    CacheError, DafCache, DafCacheExt, DafCacheValue, MokaCache, PostgresCache, cache_context,
    native_cache,
};
pub use generation::Generation;
