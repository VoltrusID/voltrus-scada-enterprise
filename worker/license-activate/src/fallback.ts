// Perpetual fallback licence of the SCADA add-on (voltrus-console migration 0092).
//
// After 12 consecutive paid months on one key (one yearly payment or twelve monthly ones) the site keeps the
// add-on forever on every SCADA build released on or before the end of its paid coverage. The console computes
// it per key; this worker reads it from CONSOLE_DB and signs it into the activation as `fallback_until` (Unix
// seconds), so an install that is offline when the subscription lapses already holds it.
//
// CONSOLE_DB contract (do not change without the console):
//   scada_fallback (license_code, fallback_until ms)   a view; one row per key that has earned a fallback
//
// Like the per-site fields, `fallback_until` is signed only for a client that lists the "fallback" feature: an
// older SCADA build re-serialises the payload without it and would reject the signature. A key whose
// subscription has lapsed (Polar revoked it, or the console licence expired) is still signed for such a
// client when it has a fallback; older clients get the refusal they always got.
import type { Env } from "./env";

export const FEATURE_FALLBACK = "fallback";

export const FALLBACK_SQL = "SELECT MAX(fallback_until) AS fallback_until FROM scada_fallback WHERE license_code = ?";

/** True when the client can verify (and honour) a signed `fallback_until`. */
export function fallbackAware(features: unknown): boolean {
  return Array.isArray(features) && features.includes(FEATURE_FALLBACK);
}

/** The fallback cutoff of a key in Unix seconds; null when it has none or the console can't be read. */
export async function readFallback(env: Env, licenseCode: string): Promise<number | null> {
  try {
    const row = await env.CONSOLE_DB.prepare(FALLBACK_SQL).bind(licenseCode).first<{ fallback_until: number | null }>();
    const ms = row?.fallback_until;
    return typeof ms === "number" && Number.isFinite(ms) && ms > 0 ? Math.floor(ms / 1000) : null;
  } catch (e) {
    // Console not migrated yet or D1 down: no fallback is signed, nothing else changes.
    console.error(`console fallback lookup failed for ${licenseCode}: ${e instanceof Error ? e.message : String(e)}`);
    return null;
  }
}
