/**
 * Cache tiers, mirroring theSix hierarchy and daf-core's `Tier`.
 *
 * L0 in-memory, L1 LRU, L2 Moka, L3 Redis, L4 Sled,
 * L5 HelixDB / Oxigraph, L6 authority node Postgres — with L5 capable of
 * being promoted to authority if Postgres is not needed.
 *
 * Authority is a configured role, not a tier number: `authorityTier` is
 * normally L6, and may be L5 when promoted. When L5 is authority, L5
 * leaves the cache ladder and the last cache rung becomes L4.
 */

export type TierId = "L0" | "L1" | "L2" | "L3" | "L4" | "L5" | "L6";

export type BackendKind =
  | "InMemory"
  | "Lru"
  | "Moka"
  | "Redis"
  | "Sled"
  | "Helix"
  | "Oxigraph"
  | "Origin"
  | "Postgres";

export const ALL_TIERS: readonly TierId[] = ["L0", "L1", "L2", "L3", "L4", "L5", "L6"];

/** The cache rungs (everything that is not currently the authority tier). */
export const CACHE_TIERS: readonly TierId[] = ["L0", "L1", "L2", "L3", "L4", "L5"];

export const TIER_BACKENDS: Record<TierId, BackendKind> = {
  L0: "InMemory",
  L1: "Lru",
  L2: "Moka",
  L3: "Redis",
  L4: "Sled",
  L5: "Helix",
  L6: "Postgres",
};

/** L5's backend may be HelixDB or Oxigraph; both are L5. */
export const L5_BACKENDS: readonly BackendKind[] = ["Helix", "Oxigraph", "Origin"];

/** L5 can be promoted to authority when Postgres is not needed. */
export const L5_PROMOTABLE_TO_AUTHORITY = true;

/** Default authority tier. */
export const DEFAULT_AUTHORITY_TIER: TierId = "L6";

/**
 * The last cache rung for a given authority tier. With the default L6
 * authority the last cache rung is L5; with L5 promoted to authority it
 * is L4, because L5 has left the cache ladder.
 */
export function lastCacheTier(authorityTier: TierId): TierId {
  return authorityTier === "L5" ? "L4" : "L5";
}

/** Cache rungs for a given authority tier, in ladder order. */
export function cacheLadder(authorityTier: TierId): TierId[] {
  const last = lastCacheTier(authorityTier);
  return CACHE_TIERS.filter((t) => tierIndex(t) <= tierIndex(last));
}

export function tierIndex(tier: TierId): number {
  return ALL_TIERS.indexOf(tier);
}

export function isAuthorityTier(tier: TierId, authorityTier: TierId): boolean {
  return tier === authorityTier;
}
