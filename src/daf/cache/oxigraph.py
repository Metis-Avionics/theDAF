"""L5 Oxigraph cache: an RDF/SPO projection of cache entries on PyOxigraph.

This mirrors theSix ``L5OxigraphBackend`` (``src/tier/backends/l5_oxigraph.rs``)
quad-for-quad, so a Python store and a Rust store holding the same entries are
the same RDF dataset:

- subject: ``NamedNode("urn:thesix:entry:" + hex(key utf-8 bytes))``
- predicate: ``NamedNode("urn:thesix:value")``
- object: simple ``Literal(hex(value bytes))``
- graph: the default graph

``set`` is remove-then-insert (a re-set must not accumulate quads for the same
subject), TTL is ignored exactly as in Rust, and the store is in-process and
**volatile** — PyOxigraph's in-memory ``Store`` is not durable, and neither is
this cache. The persistent local rung is L4 (Sled); this rung is the RDF
projection source, queryable with SPARQL instead of only by key.

Differences from the Rust tier, by design:

- Values are JSON-encoded to bytes before hex-encoding. The Rust tier stores
  raw ``Vec<u8>``; the Python reference cache stores DAF query results, which
  are JSON values in practice (the daf-six envelope is ``Json(JsonValue)``).
  Values must therefore be JSON-serialisable; a value that is not raises
  ``TypeError``. This is a documented divergence from :class:`MemoryCache`,
  which accepts any ``copy.deepcopy``-able value.
- ``delete_prefix`` / ``shake`` scan the store for subjects under the prefix.
  Rust has no prefix delete (the control plane keeps only key hashes); the
  Python reference needs prefix invalidation for ``DataAccess``, so it is
  implemented here as a store scan, not as a Rust tier operation.

PyOxigraph is an optional extra (``pip install "thedaf[oxigraph]"``). Importing
this module without it raises an ``ImportError`` with that hint; the rest of
``daf`` keeps working.
"""

from __future__ import annotations

import builtins
import json
import logging
from typing import Any

try:
    from pyoxigraph import (
        DefaultGraph,
        Literal,
        NamedNode,
        Quad,
        QuerySolutions,
        Store,
    )
except ImportError as _exc:  # pyoxigraph is an optional extra
    raise ImportError(
        'OxigraphCache requires PyOxigraph: pip install "thedaf[oxigraph]"'
    ) from _exc

logger = logging.getLogger(__name__)

#: Namespace for entry subjects. Changing it orphans every existing entry,
#: exactly as in the Rust backend — it is a constant, not an argument.
ENTRY_NS = "urn:thesix:entry:"
#: Predicate marking the value slot of an entry.
VALUE_PRED = "urn:thesix:value"


def _hex_encode(data: bytes) -> str:
    return data.hex()


def _hex_decode(text: str) -> bytes:
    if len(text) % 2 != 0:
        raise ValueError("hex string has odd length")
    return bytes.fromhex(text)


def subject_for(key: str) -> NamedNode:
    """Build the entry subject IRI for a key, as the Rust backend does."""
    return NamedNode(ENTRY_NS + _hex_encode(key.encode("utf-8")))


def value_predicate() -> NamedNode:
    """Build the predicate naming the value slot of an entry."""
    return NamedNode(VALUE_PRED)


def _encode_value(value: Any) -> bytes:
    try:
        return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode(
            "utf-8"
        )
    except (TypeError, ValueError) as exc:
        raise TypeError(
            "OxigraphCache values must be JSON-serialisable "
            f"(got {type(value).__name__})"
        ) from exc


def _decode_value(data: bytes) -> Any:
    return json.loads(data.decode("utf-8"))


class OxigraphCache:
    """In-process RDF cache implementing the ``Cache`` protocol on PyOxigraph.

    Each entry is one quad in the default graph (see the module docstring).
    ``max_size`` is accepted for interface compatibility with
    :class:`~daf.cache.memory.MemoryCache` and is currently ignored: the Rust
    tier has no eviction either (eviction is tier-defined and this tier
    defines none).
    """

    def __init__(self, max_size: int = 0) -> None:
        """Initialize an empty in-process store.

        Args:
            max_size: Accepted for interface compatibility; currently ignored.
        """
        if max_size < 0:
            raise ValueError("max_size must be non-negative (0 = unbounded)")
        self._store = Store()
        self._max_size = max_size

    @property
    def store(self) -> Store:
        """The underlying PyOxigraph store (read-only access for SPARQL)."""
        return self._store

    def _find_value(self, key: str) -> bytes | None:
        subject = subject_for(key)
        for quad in self._store.quads_for_pattern(subject, None, None, None):
            if quad.subject == subject:
                if isinstance(quad.object, Literal):
                    return _hex_decode(quad.object.value)
                return b""
        return None

    async def get(self, key: str) -> Any | None:
        """Retrieve a value, or ``None`` if the key is absent.

        Returns an independent copy: the value is re-decoded from JSON on
        every read, so callers cannot mutate stored state in place.
        """
        logger.debug("oxigraph cache get", extra={"key": key})
        raw = self._find_value(key)
        if raw is None:
            return None
        return _decode_value(raw)

    async def set(self, key: str, value: Any) -> None:
        """Store a value, replacing any previous quad for the key."""
        logger.debug("oxigraph cache set", extra={"key": key})
        subject = subject_for(key)
        predicate = value_predicate()
        # Replace-then-insert: remove every existing quad for this subject
        # first. Removing the *new* quad would remove nothing (its literal
        # differs from the stored one), so a re-set would accumulate quads.
        # The Rust backend has the same shape — see the report.
        for old in list(self._store.quads_for_pattern(subject, None, None, None)):
            self._store.remove(old)
        quad = Quad(
            subject,
            predicate,
            Literal(_hex_encode(_encode_value(value))),
            DefaultGraph(),
        )
        self._store.add(quad)

    async def delete(self, key: str) -> None:
        """Delete the entry for ``key``, if present."""
        logger.debug("oxigraph cache delete", extra={"key": key})
        subject = subject_for(key)
        for quad in list(self._store.quads_for_pattern(subject, None, None, None)):
            self._store.remove(quad)

    def _keys_with_prefix(self, prefix: str) -> builtins.set[str]:
        wanted = ENTRY_NS + _hex_encode(prefix.encode("utf-8"))
        keys: builtins.set[str] = builtins.set()
        for quad in self._store.quads_for_pattern(None, None, None, None):
            subject = quad.subject
            if isinstance(subject, NamedNode) and subject.value.startswith(wanted):
                keys.add(_hex_decode(subject.value[len(ENTRY_NS) :]).decode("utf-8"))
        return keys

    async def delete_prefix(self, prefix: str) -> None:
        """Delete all values with keys starting with ``prefix``."""
        logger.debug("oxigraph cache delete_prefix", extra={"prefix": prefix})
        for key in self._keys_with_prefix(prefix):
            await self.delete(key)

    async def shake(self, prefix: str) -> int:
        """Delete all values with keys starting with ``prefix``.

        Returns the number of keys removed.
        """
        logger.debug("oxigraph cache shake", extra={"prefix": prefix})
        keys = self._keys_with_prefix(prefix)
        for key in keys:
            await self.delete(key)
        return len(keys)

    async def clear(self) -> None:
        """Clear all values from the store."""
        logger.debug("oxigraph cache clear")
        for quad in list(self._store.quads_for_pattern(None, None, None, None)):
            self._store.remove(quad)

    async def has(self, key: str) -> bool:
        """Check whether ``key`` exists in the store."""
        logger.debug("oxigraph cache has", extra={"key": key})
        return self._find_value(key) is not None

    def sparql(self, query: str) -> list[dict[str, str]]:
        """Run a SPARQL SELECT query against the store.

        Returns one dict per solution row, mapping variable names to their
        string values. Only SELECT queries are supported; anything else raises
        ``ValueError``. This is what makes the rung a *source* rather than a
        plain key/value store: a consumer can query across entries.
        """
        if "select" not in query.strip().lower()[:20]:
            raise ValueError("OxigraphCache.sparql supports SELECT queries only")
        results = self._store.query(query)
        if not isinstance(results, QuerySolutions):
            raise ValueError("OxigraphCache.sparql supports SELECT queries only")
        rows: list[dict[str, str]] = []
        for solution in results:
            row: dict[str, str] = {}
            for variable in results.variables:
                term = solution[variable]
                value = getattr(term, "value", None)
                row[variable.value] = value if isinstance(value, str) else str(term)
            rows.append(row)
        return rows
