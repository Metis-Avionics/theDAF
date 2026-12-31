"""L5 HelixDB cache: a key/value projection onto HelixDB over its Cypher HTTP endpoint.

This mirrors theSix ``L5HelixBackend`` (``src/tier/backends/l5_helix.rs``)
statement-for-statement, so a Python client and a Rust client talking to the
same instance read and write the same nodes:

- endpoint: ``POST {base_url}/v2/cypher`` with body
  ``{"query": ..., "parameters": {...}}`` and response
  ``{"columns": [...], "rows": [[...], ...]}``
- mapping: one ``(:ThesixEntry {key: <hex(key)>, value: <hex(value)>,
  expiry: <millis | 0>})`` node per entry; reads lazily delete expired nodes
- ``set`` is match-then-create — the Cypher profile rejects ``MERGE``, so
  the two statements are not one atomic upsert; a concurrent writer can
  interleave between them (last-writer-wins at the node)

Why direct Cypher and not the HelixDB Python SDK (``helix-db`` on PyPI)?
The same reason the Rust tier does not use the ``helix-db`` crate: the SDK
sends *named queries* the server must already define, so a generic tier built
on it would need a Helix project of its own — a deployment, not a backend.
OpenCypher statements are self-contained and need nothing deployed on the
server. The SDK is therefore not a dependency of this module, and switching
the Rust tier to the SDK would be a separate, deliberate decision, not a
side effect of this file.

Differences from the Rust tier, by design:

- Values are JSON-encoded to bytes before hex-encoding (as in
  :mod:`daf.cache.oxigraph`). The Rust tier stores raw ``Vec<u8>``; the
  Python reference cache stores DAF query results, which are JSON values in
  practice. Values must be JSON-serialisable; anything else raises
  ``TypeError``.
- Transport is the standard library (``urllib``) run in a thread via
  ``asyncio.to_thread`` — no new runtime dependency, and no event-loop
  blocking. Only ``http://`` URLs are accepted, exactly as in Rust: an
  ``https://`` URL is a construction-time ``ValueError``, not a silently
  plaintext connection (TLS is a later phase).
- Capability is ``Delegated``, never ``Verified``: no test in this package
  has read a value back from a restarted HelixDB yet. The live tests are
  gated behind ``THESIX_HELIX_URL`` and skip loudly without it.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import time
import urllib.error
import urllib.request
from typing import Any

logger = logging.getLogger(__name__)

#: Node label for cache entries. Changing it orphans every existing entry.
ENTRY_LABEL = "ThesixEntry"
#: Expiry value meaning "never expires".
NO_EXPIRY = 0


class HelixUnavailableError(RuntimeError):
    """The HelixDB instance cannot serve right now.

    Covers: the server is down, the URL is wrong, or a statement was
    rejected. None of those is a property of the key.
    """


class HelixSerializationError(RuntimeError):
    """The server answered, but not in the shape this client understands."""


def _hex_encode(data: bytes) -> str:
    return data.hex()


def _hex_decode(text: str) -> bytes:
    if len(text) % 2 != 0:
        raise ValueError("hex string has odd length")
    return bytes.fromhex(text)


def _now_millis() -> int:
    return int(time.time() * 1000)


def _as_i64(value: Any) -> int | None:
    # Iterative, not recursive: Rule 1 of the power-of-ten gates forbids
    # recursion. A dict wraps its payload under "value"; unwrap in a loop,
    # bounded to 16 levels so a cyclic dict cannot hang the caller (the
    # recursive form would have raised RecursionError instead).
    for _ in range(16):
        if not isinstance(value, dict):
            break
        value = value.get("value")
    else:
        return None
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, str):
        try:
            return int(value)
        except ValueError:
            return None
    return None


def _encode_value(value: Any) -> bytes:
    try:
        return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode(
            "utf-8"
        )
    except (TypeError, ValueError) as exc:
        raise TypeError(
            f"HelixCache values must be JSON-serialisable (got {type(value).__name__})"
        ) from exc


def _decode_value(data: bytes) -> Any:
    return json.loads(data.decode("utf-8"))


class HelixCache:
    """A cache over a HelixDB instance, implementing the ``Cache`` protocol.

    ``base_url`` is the instance root, e.g. ``http://localhost:6969`` — the
    ``/v2/cypher`` path is appended here. Only ``http://`` is accepted.
    """

    def __init__(
        self,
        base_url: str,
        *,
        api_key: str | None = None,
        database_id: str | None = None,
        timeout: float = 10.0,
    ) -> None:
        """Initialize the client.

        Args:
            base_url: Instance root, e.g. ``http://localhost:6969``.
            api_key: Optional Helix cluster API key (``Authorization: Bearer``).
                Local servers take no authentication; Helix Cloud gateways do.
            database_id: Optional shared-gateway routing (``X-Helix-Database-Id``).
            timeout: Per-request timeout in seconds.

        Raises:
            ValueError: If ``base_url`` is not an ``http://`` URL.
        """
        if not base_url.startswith("http://"):
            raise ValueError(
                "HelixCache accepts http:// URLs only "
                "(TLS is a later phase, not a silently-plaintext connection)"
            )
        self._base_url = base_url.rstrip("/")
        self._api_key = api_key
        self._database_id = database_id
        self._timeout = timeout

    @property
    def base_url(self) -> str:
        """The instance root this client talks to."""
        return self._base_url

    def _cypher_sync(self, query: str, parameters: dict[str, Any]) -> list[list[Any]]:
        body = json.dumps({"query": query, "parameters": parameters}).encode("utf-8")
        # base_url is validated http://-only in __init__.
        request = urllib.request.Request(  # noqa: S310
            f"{self._base_url}/v2/cypher",
            data=body,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        if self._api_key is not None:
            request.add_header("Authorization", f"Bearer {self._api_key}")
        if self._database_id is not None:
            request.add_header("X-Helix-Database-Id", self._database_id)
        try:
            # URL is built from the validated http:// base_url.
            with urllib.request.urlopen(request, timeout=self._timeout) as response:  # noqa: S310
                payload = json.loads(response.read().decode("utf-8"))
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as exc:
            raise HelixUnavailableError(f"HelixDB request failed: {exc}") from exc
        if not isinstance(payload, dict) or not isinstance(payload.get("rows"), list):
            raise HelixSerializationError(
                "HelixDB response has no 'rows' — protocol mismatch"
            )
        return [row if isinstance(row, list) else [] for row in payload["rows"]]

    async def _cypher(self, query: str, parameters: dict[str, Any]) -> list[list[Any]]:
        return await asyncio.to_thread(self._cypher_sync, query, parameters)

    async def _read_row(self, key: str) -> tuple[str, int] | None:
        rows = await self._cypher(
            f"MATCH (n:{ENTRY_LABEL} {{key: $key}}) "
            "RETURN n.value AS value, n.expiry AS expiry LIMIT 1",
            {"key": _hex_encode(key.encode("utf-8"))},
        )
        if not rows:
            return None
        row = rows[0]
        if not row or not isinstance(row[0], str):
            raise HelixSerializationError("HelixDB row has no string value")
        expiry = _as_i64(row[1]) if len(row) > 1 else NO_EXPIRY
        return row[0], expiry if expiry is not None else NO_EXPIRY

    async def get(self, key: str) -> Any | None:
        """Retrieve a value, or ``None`` if absent or expired.

        Expired nodes are lazily deleted, as in the Rust tier.
        """
        logger.debug("helix cache get", extra={"key": key})
        row = await self._read_row(key)
        if row is None:
            return None
        value_hex, expiry = row
        if expiry != NO_EXPIRY and _now_millis() >= expiry:
            # Lazy expiry is best-effort; a failure surfaces on next access.
            with contextlib.suppress(HelixUnavailableError):
                await self.delete(key)
            return None
        return _decode_value(_hex_decode(value_hex))

    async def set(self, key: str, value: Any, ttl: float | None = None) -> None:
        """Store a value, with optional TTL in seconds.

        ``ttl`` is honoured here (unlike the Oxigraph tier, which ignores it):
        the stored expiry is an absolute deadline in milliseconds, or ``0``.
        """
        logger.debug("helix cache set", extra={"key": key})
        key_hex = _hex_encode(key.encode("utf-8"))
        value_hex = _hex_encode(_encode_value(value))
        expiry = NO_EXPIRY if ttl is None else _now_millis() + int(ttl * 1000)
        params = {"key": key_hex, "value": value_hex, "expiry": expiry}
        updated = await self._cypher(
            f"MATCH (n:{ENTRY_LABEL} {{key: $key}}) "
            "SET n.value = $value, n.expiry = $expiry RETURN n.key AS key",
            params,
        )
        if updated:
            return
        created = await self._cypher(
            f"CREATE (n:{ENTRY_LABEL} {{key: $key, value: $value, expiry: $expiry}}) "
            "RETURN n.key AS key",
            params,
        )
        if not created:
            raise HelixUnavailableError("HelixDB create returned no row")

    async def delete(self, key: str) -> None:
        """Delete the entry for ``key``, if present."""
        logger.debug("helix cache delete", extra={"key": key})
        await self._cypher(
            f"MATCH (n:{ENTRY_LABEL} {{key: $key}}) DETACH DELETE n",
            {"key": _hex_encode(key.encode("utf-8"))},
        )

    async def _keys_with_prefix(self, prefix: str) -> list[str]:
        rows = await self._cypher(
            f"MATCH (n:{ENTRY_LABEL}) WHERE n.key STARTS WITH $prefix "
            "RETURN n.key AS key",
            {"key": _hex_encode(prefix.encode("utf-8"))},
        )
        keys: list[str] = []
        for row in rows:
            if row and isinstance(row[0], str):
                keys.append(_hex_decode(row[0]).decode("utf-8"))
        return keys

    async def delete_prefix(self, prefix: str) -> None:
        """Delete all values with keys starting with ``prefix``."""
        logger.debug("helix cache delete_prefix", extra={"prefix": prefix})
        for key in await self._keys_with_prefix(prefix):
            await self.delete(key)

    async def shake(self, prefix: str) -> int:
        """Delete all values with keys starting with ``prefix``.

        Returns the number of keys removed.
        """
        logger.debug("helix cache shake", extra={"prefix": prefix})
        keys = await self._keys_with_prefix(prefix)
        for key in keys:
            await self.delete(key)
        return len(keys)

    async def clear(self) -> None:
        """Clear all ``ThesixEntry`` nodes from the instance."""
        logger.debug("helix cache clear")
        await self._cypher(f"MATCH (n:{ENTRY_LABEL}) DETACH DELETE n", {})

    async def has(self, key: str) -> bool:
        """Check whether ``key`` exists and is not expired."""
        logger.debug("helix cache has", extra={"key": key})
        row = await self._read_row(key)
        if row is None:
            return False
        _, expiry = row
        return expiry == NO_EXPIRY or _now_millis() < expiry
