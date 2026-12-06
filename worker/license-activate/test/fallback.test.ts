// Perpetual fallback: the cutoff from the console's scada_fallback view is signed as `fallback_until` (Unix
// seconds) for clients that list the "fallback" feature, and a lapsed key with a fallback keeps being signed
// for its bound device.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FALLBACK_SQL, fallbackAware } from "../src/fallback";
import { DAY, FP, KEY, openActivation, openActivationRaw, post, reply, setup, volreq, type Binding, type ConsoleLicense } from "./helpers";

beforeEach(() => {
  vi.spyOn(console, "log").mockImplementation(() => {});
  vi.spyOn(console, "error").mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const AWARE = { features: ["site_support", "fallback"] };
const SITE_ONLY = { features: ["site_support"] };
const bound: Binding = { fingerprint_hash: FP, revoked: 0, tier: "integrator", device_limit: null };
const CUTOFF_MS = Date.UTC(2027, 11, 6);
const CUTOFF_S = CUTOFF_MS / 1000;

describe("fallback_until is signed for clients that can verify it", () => {
  it("an active yearly key with a fallback signs it after the other fields", async () => {
    const end = new Date(CUTOFF_MS).toISOString();
    const t = setup({ binding: bound, info: { tier: "integrator", expires_at: end, recurring: true }, consoleFallbackMs: CUTOFF_MS });
    const out = await reply(await post(t.env, "/renew", volreq(KEY, FP, AWARE)));
    expect(out).toMatchObject({ success: true, expires_at: end, fallback_until: CUTOFF_S });
    const { payload, keys } = await openActivationRaw(out.activation_file!);
    expect(payload).toMatchObject({ expires_at: end, fallback_until: CUTOFF_S });
    expect(keys[keys.length - 1]).toBe("fallback_until");
    expect(t.consoleDb.calls.find((c) => c.sql === FALLBACK_SQL)?.args).toEqual([KEY]);
  });

  it("a client without the feature never gets the field and the console is not asked", async () => {
    const t = setup({ binding: bound, info: { tier: "integrator", expires_at: null, recurring: false }, consoleFallbackMs: CUTOFF_MS });
    const out = await reply(await post(t.env, "/renew", volreq(KEY, FP, SITE_ONLY)));
    expect(out.fallback_until).toBeNull();
    const { keys } = await openActivationRaw(out.activation_file!);
    expect(keys).not.toContain("fallback_until");
    expect(t.consoleDb.calls.some((c) => c.sql === FALLBACK_SQL)).toBe(false);
  });

  it("a key with no fallback (under 12 paid months) and an unmigrated console sign no field", async () => {
    for (const consoleFallbackMs of [null, undefined]) {
      const t = setup({ binding: bound, info: { tier: "integrator", expires_at: null, recurring: false }, consoleFallbackMs });
      const out = await reply(await post(t.env, "/renew", volreq(KEY, FP, AWARE)));
      expect(out.success).toBe(true);
      expect((await openActivationRaw(out.activation_file!)).keys).not.toContain("fallback_until");
    }
  });
});

describe("a lapsed subscription key", () => {
  it("Polar revoked it: with a fallback the bound device still gets a signed activation ending at its coverage", async () => {
    const t = setup({ binding: { ...bound, tier: "enterprise" }, polarStatus: "revoked", consoleFallbackMs: CUTOFF_MS });
    const res = await post(t.env, "/renew", volreq(KEY, FP, AWARE));
    expect(res.status).toBe(200);
    const out = await reply(res);
    expect(out).toMatchObject({ tier: "enterprise", expires_at: new Date(CUTOFF_MS).toISOString(), fallback_until: CUTOFF_S });
    expect(await openActivation(out.activation_file!)).toMatchObject({ tier: "enterprise", fallback_until: CUTOFF_S });
    // Never spends a Polar usage, never rebinds.
    expect(t.bindings.calls.some((c) => c.sql.startsWith("INSERT INTO license_bindings"))).toBe(false);
  });

  it("Polar revoked it: without a fallback, on another device, or for an old client it is refused as before", async () => {
    const none = await post(setup({ binding: bound, polarStatus: "revoked", consoleFallbackMs: null }).env, "/renew", volreq(KEY, FP, AWARE));
    expect(await reply(none)).toMatchObject({ code: "revoked" });
    const other = await post(setup({ binding: bound, polarStatus: "revoked", consoleFallbackMs: CUTOFF_MS }).env, "/renew", volreq(KEY, "other", AWARE));
    expect(await reply(other)).toMatchObject({ code: "fingerprint_mismatch" });
    const unbound = await post(setup({ binding: null, polarStatus: "revoked", consoleFallbackMs: CUTOFF_MS }).env, "/activate", volreq(KEY, FP, AWARE));
    expect(await reply(unbound)).toMatchObject({ code: "revoked" });
    const old = await post(setup({ binding: bound, polarStatus: "revoked", consoleFallbackMs: CUTOFF_MS }).env, "/renew", volreq(KEY, FP, SITE_ONLY));
    expect(await reply(old)).toMatchObject({ code: "revoked" });
  });

  describe("console VLT licence", () => {
    const code = "VLT-AAAAA-BBBBB-CCCCC";
    const lic = (over: Partial<ConsoleLicense> = {}): ConsoleLicense => ({
      id: "lic-1",
      status: "active",
      expires_at: Date.now() - 30 * DAY,
      seat_limit: 1,
      tier: "integrator",
      ...over,
    });

    it("expired with a fallback: signed for the seated device with its past expiry", async () => {
      const t = setup({ consoleLicense: lic({ expires_at: CUTOFF_MS - 400 * DAY }), seated: true, consoleFallbackMs: CUTOFF_MS - 400 * DAY });
      const out = await reply(await post(t.env, "/renew", volreq(code, FP, AWARE)));
      expect(out).toMatchObject({ success: true, fallback_until: (CUTOFF_MS - 400 * DAY) / 1000 });
    });

    it("expired: no fallback, an old client or a new device are refused", async () => {
      const none = await post(setup({ consoleLicense: lic(), seated: true, consoleFallbackMs: null }).env, "/renew", volreq(code, FP, AWARE));
      expect(await reply(none)).toMatchObject({ code: "expired" });
      const old = await post(setup({ consoleLicense: lic(), seated: true, consoleFallbackMs: Date.now() - 30 * DAY }).env, "/renew", volreq(code, FP, SITE_ONLY));
      expect(await reply(old)).toMatchObject({ code: "expired" });
      const fresh = setup({ consoleLicense: lic(), seated: false, consoleFallbackMs: Date.now() - 30 * DAY });
      expect(await reply(await post(fresh.env, "/activate", volreq(code, FP, AWARE)))).toMatchObject({ code: "expired" });
      expect(fresh.consoleDb.calls.some((c) => c.sql.startsWith("INSERT"))).toBe(false);
    });

    it("a refunded (revoked) licence is refused even with a stale fallback row", async () => {
      const res = await post(setup({ consoleLicense: lic({ status: "revoked" }), seated: true, consoleFallbackMs: CUTOFF_MS }).env, "/renew", volreq(code, FP, AWARE));
      expect(await reply(res)).toMatchObject({ code: "revoked" });
    });
  });
});

describe("wire vector shared with the SCADA binary", () => {
  it("issued with a site, support and a fallback", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date("2026-12-06T00:00:00.000Z"));
    const t = setup({
      info: { tier: "integrator", expires_at: "2027-12-06T00:00:00.000Z", recurring: true },
      consoleSite: { site: { id: "site-1", name: "Plant 1" }, support_until_ms: 1_828_569_600_000 },
      consoleFallbackMs: 1_828_569_600_000,
    });
    const out = await reply(await post(t.env, "/activate", volreq("VOLTRUS-VECTOR", "sha256:vector", AWARE)));
    expect(out.activation_file).toBe(VECTOR_FALLBACK);
  });

  it("fallbackAware reads the features list", () => {
    expect(fallbackAware(["fallback"])).toBe(true);
    expect(fallbackAware(["site_support"])).toBe(false);
    expect(fallbackAware(undefined)).toBe(false);
  });
});

const VECTOR_FALLBACK =
  "Vk9MQUNUAXsidmVyc2lvbiI6MiwibGljZW5zZV9rZXkiOiJWT0xUUlVTLVZFQ1RPUiIsImZpbmdlcnByaW50X2hhc2giOiJzaGEyNTY6dmVjdG9yIiwiaXNzdWVkX2F0IjoiMjAyNi0xMi0wNlQwMDowMDowMC4wMDBaIiwiZXhwaXJlc19hdCI6IjIwMjctMTItMDZUMDA6MDA6MDAuMDAwWiIsInRpZXIiOiJpbnRlZ3JhdG9yIiwiZGV2aWNlX2xpbWl0IjpudWxsLCJzaXRlX2lkIjoic2l0ZS0xIiwic2l0ZV9uYW1lIjoiUGxhbnQgMSIsInN1cHBvcnRfdW50aWwiOjE4Mjg1Njk2MDAsImZhbGxiYWNrX3VudGlsIjoxODI4NTY5NjAwLCJzaWduYXR1cmUiOiIzMTJmMDhlMTUxNzQxYmVhMjlmOGQyZGQ5M2FlMTZlMTNmZTg2ZWRjZjgzOTRlNjliY2NhMDdjMTJlNDdiYzNhOWFkOGI5YmUzYWZiY2UwNjNjZDk4OTk5Y2QyMzMxYTE2M2ZmZjlkYjgzNWU1NjA4ZDQyYzRhMWE4YmRmMDcwYiJ9";
