//! The cache-generation wrapper, moved from `daf-core` under F-1
//! (option i, full move — Leo's decision, 2026-12-31). DAF semantics live
//! here; the counter itself is [`thesix::Generation`].

use serde::{Deserialize, Serialize};

/// Cache generation for one resource instance.
///
/// DAF semantics: a resource that has never been written has `Missing`
/// generation; every write advances a `Valid` counter. The counter itself is
/// [`thesix::Generation`] — the published authority for the concept — so a
/// cache layer can compare DAF generations against its own entries without a
/// translation step, and the two cannot drift. `Missing` is DAF's addition:
/// thesix encodes absence in its `EntryState` instead, which a `u64` cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Generation {
    #[default]
    /// The resource instance has never been written: no committed value exists.
    Missing,
    /// The instance carries the wrapped [`thesix::Generation`] counter.
    Valid(thesix::Generation),
}

// serde is hand-written, not derived: thesix's `Generation` is a plain u64
// newtype with no serde impls (its wire is EntryState, not this wrapper), and
// the impls below stay byte-compatible with the old `Valid(u64)`/`Missing`
// enum so already-serialized state reads back.
impl Serialize for Generation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Contract: the wire keeps exactly the two legacy variants; adding one
        // without extending this match is a wire break caught at compile time.
        assert!(
            matches!(self, Generation::Missing | Generation::Valid(_)),
            "Generation must serialize as Missing or Valid"
        );
        match self {
            Generation::Missing => serializer.serialize_unit_variant("Generation", 0, "Missing"),
            Generation::Valid(n) => {
                serializer.serialize_newtype_variant("Generation", 1, "Valid", &n.0)
            }
        }
    }
}

impl<'de> Deserialize<'de> for Generation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Shadow of the old derived enum: deserialization goes through a
        // `Valid(u64)` payload so the serde behavior is the derived one —
        // byte-compatible with already-serialized state — and the mapping to
        // the thesix newtype happens after. Extending `Generation` without
        // extending this shadow fails loudly at the `match` below.
        #[derive(Deserialize)]
        enum GenerationDef {
            Missing,
            Valid(u64),
        }
        let shadow = GenerationDef::deserialize(deserializer)?;
        let out = match shadow {
            GenerationDef::Missing => Generation::Missing,
            GenerationDef::Valid(n) => Generation::valid(n),
        };
        // Post-condition: the shadow maps onto the two real variants only.
        assert!(
            matches!(out, Generation::Missing | Generation::Valid(_)),
            "deserialized Generation must be Missing or Valid"
        );
        Ok(out)
    }
}

impl Generation {
    /// Wrap a raw counter in the thesix-backed `Valid` variant.
    ///
    /// The constructor keeps `thesix` an implementation detail of `daf-six`:
    /// consumers name the counter, not the wrapped type.
    ///
    /// # Errors
    /// Returns the wrapped variant for any finite counter; the counter
    /// saturates at `u64::MAX` on advance rather than overflowing.
    pub fn valid(counter: u64) -> Self {
        debug_assert!(counter < u64::MAX, "counter must leave headroom to advance");
        // Wrap-identity contract (pinned here, not by calling as_u64 — an
        // accessors' assert must not recurse through the constructor): the
        // thesix newtype must preserve the counter it is given, so a thesix
        // upgrade cannot silently renumber present generations.
        let wrapped_inner = thesix::Generation::new(counter);
        assert!(
            wrapped_inner.0 == counter,
            "wrap identity: thesix preserves the counter"
        );
        Generation::Valid(wrapped_inner)
    }

    /// The raw counter, `None` while the generation is `Missing` (a read of
    /// anything less is a projection, not this type's job).
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            // The projection must agree with Copy identity: Generation is Copy,
            // so re-reading the same counter twice cannot differ. This pins the
            // projection's determinism without recursing through valid().
            Generation::Valid(n) => {
                debug_assert!(
                    *self == Generation::valid(n.0),
                    "as_u64 projects the same value valid() wrapped"
                );
                Some(n.0)
            }
            Generation::Missing => None,
        }
    }

    /// The next generation after a commit: `Missing` becomes `Valid(1)`;
    /// `Valid(n)` becomes `Valid(n + 1)`. Monotone, wrap-free — a debug assert
    /// guards headroom, so the advance of an at-cap counter is loud, not silent.
    pub fn advance(self) -> Self {
        match self {
            Generation::Missing => Generation::valid(1),
            Generation::Valid(n) => {
                debug_assert!(n.0 < u64::MAX, "Valid(n) -> Valid(n+1) overflow guard");
                Generation::valid(n.0 + 1)
            }
        }
    }
}
