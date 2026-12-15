//! `daf-six` — the thesix-facing cache façade, the plan-of-record name
//! consumers import instead of reaching into `daf-core`'s lib root.
//!
//! Re-export only: `daf-core` keeps its own 0.3.x definitions (DAF's cache
//! authority — generation, native `thesix::CacheManager` ladder, context and
//! extension trait — lives there), and this crate is the stable downstream
//! surface over them:
//!
//! * [`Generation`] — the cache-generation wrapper (`Missing | Valid(thesix::Generation)`);
//! * [`DafCache`] / [`DafCacheValue`] — the native cache alias and its value enum;
//! * [`cache_context`] / [`native_cache`] — the internal identity framing and the
//!   L0..L5 ladder builder;
//! * [`DafCacheExt`] — `daf_get`/`daf_set`/`daf_remove`/`daf_invalidate` plus the
//!   generation control plane, with thesix's miss sentinel mapped to `Ok(None)`;
//! * [`MokaCache`] — the user-selected `moka` `thesix::CacheTier` rung;
//! * [`CacheError`] with the `From<thesix::CacheError>` mapping (the mapping is a
//!   daf-core trait impl, so it applies to the re-exported error verbatim).
//!
//! There is deliberately no second definition of anything here — a façade that
//! redefines is a fork that drifts.
#![forbid(unsafe_code)]

pub use daf_core::{
    CacheError, DafCache, DafCacheExt, DafCacheValue, Generation, MokaCache, cache_context,
    native_cache,
};
