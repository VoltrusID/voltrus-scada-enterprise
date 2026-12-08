// Installation-bound licences (src/installation.ts): a key issued with installation binding is signed over the
// installation id the host sends, binds to "installation:<id>" instead of the fingerprint, and is refused for a
// client that cannot verify that. Hardware keys are signed exactly as before.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import worker from "../src/index";
import type { Env } from "../src/env";
import { BINDING_MODE_SQL, cleanInstallationId, installationAware, readBindingMode } from "../src/installation";
import {
  FP,
  INSTALLATION_ID,
  KEY,
  openActivation,
  openActivationRaw,
  post,
  reply,
  setup,
  volreq,
  type Binding,
  type ConsoleLicense,
} from "./helpers";

beforeEach(() => {
  vi.spyOn(console, "log").mockImplementation(() => {});
  vi.spyOn(console, "error").mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const AWARE = { features: ["site_support", "fallback", "installation_binding"], installation_id: INSTALLATION_ID };
const lifetime = { tier: "enterprise", expires_at: null, recurring: false };
const DEVICE = `installation:${INSTALLATION_ID}`;
const OTHER_ID = "1b0e8a5c-1f3a-4f6e-9d0a-5d1d8f4c7a11";

describe("a key issued with installation binding", () => {
  it("is signed over the installation id, after every other field, and binds to the installation", async () => {
    const t = setup({ info: lifetime, bindingMode: "installation" });
    const out = await reply(await post(t.env, "/activate", volreq(KEY, FP, AWARE)));
    expect(out).toMatchObject({ success: true, binding: "installation", installation_id: INSTALLATION_ID });
    const { payload, keys } = await openActivationRaw(out.activation_file!);
    expect(payload).toMatchObject({ binding: "installation", installation_id: INSTALLATION_ID, fingerprint_hash: FP });
    expect(keys.slice(-2)).toEqual(["binding", "installation_id"]);
    const insert = t.bindings.calls.find((c) => c.sql.startsWith("INSERT INTO license_bindings"));
    expect(insert?.args[1]).toBe(DEVICE);
    expect(t.bindings.calls.find((c) => c.sql === BINDING_MODE_SQL)?.args).toEqual([KEY]);
  });

  it("renews on the same installation from any hardware (a rescheduled pod)", async () => {
    const bound: Binding = { fingerprint_hash: DEVICE, revoked: 0, tier: "enterprise", device_limit: null };
    const t = setup({ binding: bound, info: lifetime, bindingMode: "installation" });
    const res = await post(t.env, "/renew", volreq(KEY, "sha256:another-node", AWARE));
    expect(res.status).toBe(200);
    const out = await reply(res);
    expect(await openActivation(out.activation_file!)).toMatchObject({ installation_id: INSTALLATION_ID });
    // No new binding, no Polar usage spent.
    expect(t.bindings.calls.some((c) => c.sql.startsWith("INSERT INTO license_bindings"))).toBe(false);
    expect(t.polarBodies[0]).not.toHaveProperty("increment_usage");
  });

  it("is refused for another installation, like a key bound to another device (DR: new id needs a transfer)", async () => {
    const bound: Binding = { fingerprint_hash: DEVICE, revoked: 0, tier: "enterprise", device_limit: null };
    const t = setup({ binding: bound, info: lifetime, bindingMode: "installation" });
    const res = await post(t.env, "/activate", volreq(KEY, FP, { ...AWARE, installation_id: OTHER_ID }));
    expect(res.status).toBe(403);
    expect(await reply(res)).toMatchObject({ code: "fingerprint_mismatch" });
  });

  it("is refused, not bound to the hardware, for a client without the feature or without an id", async () => {
    for (const extra of [
      { features: ["site_support", "fallback"], installation_id: INSTALLATION_ID },
      { features: ["site_support", "fallback", "installation_binding"] },
      { features: ["site_support", "fallback", "installation_binding"], installation_id: "not-an-id" },
      {},
    ]) {
      const t = setup({ info: lifetime, bindingMode: "installation" });
      const res = await post(t.env, "/activate", volreq(KEY, FP, extra));
      expect(res.status).toBe(400);
      expect(await reply(res)).toMatchObject({ success: false, code: "installation_binding_unsupported" });
      expect(t.bindings.calls.some((c) => c.sql.startsWith("INSERT INTO license_bindings"))).toBe(false);
      expect(t.polarBodies).toHaveLength(0);
    }
  });

  it("a console VLT key seats the installation, not the hardware", async () => {
    const code = "VLT-AAAAA-BBBBB-CCCCC";
    const lic: ConsoleLicense = { id: "lic-1", status: "active", expires_at: null, seat_limit: 1, tier: "enterprise" };
    const t = setup({ consoleLicense: lic, bindingMode: "installation" });
    const out = await reply(await post(t.env, "/activate", volreq(code.toLowerCase(), FP, AWARE)));
    expect(out).toMatchObject({ success: true, binding: "installation" });
    const seat = t.consoleDb.calls.find((c) => c.sql.startsWith("INSERT OR IGNORE INTO license_activations"));
    expect(seat?.args[2]).toBe(DEVICE);
    expect(t.consoleDb.calls.find((c) => c.sql.startsWith("SELECT id FROM license_activations"))?.args).toEqual(["lic-1", DEVICE]);
    expect(t.bindings.calls.find((c) => c.sql === BINDING_MODE_SQL)?.args).toEqual([code]);
    expect(await openActivation(out.activation_file!)).toMatchObject({ installation_id: INSTALLATION_ID });
  });
});

describe("hardware keys are unchanged", () => {
  it("a key without a binding row is bound to the fingerprint, with no binding fields, even for a new client", async () => {
    const t = setup({ info: lifetime });
    const out = await reply(await post(t.env, "/activate", volreq(KEY, FP, AWARE)));
    expect(out).toMatchObject({ success: true, binding: "hardware", installation_id: null });
    const { keys } = await openActivationRaw(out.activation_file!);
    expect(keys).not.toContain("binding");
    expect(keys).not.toContain("installation_id");
    expect(t.bindings.calls.find((c) => c.sql.startsWith("INSERT INTO license_bindings"))?.args[1]).toBe(FP);
  });

  it("an explicit hardware row behaves like no row", async () => {
    const t = setup({ info: lifetime, bindingMode: "hardware" });
    const out = await reply(await post(t.env, "/activate", volreq(KEY, FP, AWARE)));
    expect((await openActivationRaw(out.activation_file!)).keys).not.toContain("binding");
  });

  it("a database without the table (migration not applied) reads as hardware; other read errors refuse", async () => {
    const env = (thrown: string) =>
      ({
        DB: { prepare: () => ({ bind: () => ({ first: async () => { throw new Error(thrown); } }) }) },
      }) as unknown as Env;
    expect(await readBindingMode(env("D1_ERROR: no such table: license_binding_modes"), KEY)).toBe("hardware");
    await expect(readBindingMode(env("D1_ERROR: network"), KEY)).rejects.toThrow("network");
  });

  it("the same request issues the old-format wire vector byte for byte", async () => {
    // VECTOR_OLD_FORMAT of site-support.test.ts and enterprise/src/licensing/activation.rs, now requested by a
    // client that lists installation_binding and sends an installation id: a hardware key ignores both.
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date("2026-10-28T00:00:00.000Z"));
    const t = setup({ info: { tier: "integrator", expires_at: null, recurring: false } });
    const out = await reply(await post(t.env, "/activate", volreq("VOLTRUS-VECTOR", "sha256:vector", { features: ["site_support", "installation_binding"], installation_id: INSTALLATION_ID })));
    expect(out.activation_file).toBe(VECTOR_OLD_FORMAT);
  });
});

describe("wire vector shared with the SCADA binary", () => {
  // Verified by enterprise/src/licensing/activation.rs (VECTOR_WORKER_INSTALLATION): if either side's
  // serialisation of the binding fields changes, one of the two suites fails.
  it("an installation-bound activation", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date("2026-12-07T00:00:00.000Z"));
    const t = setup({ info: lifetime, bindingMode: "installation" });
    const out = await reply(await post(t.env, "/activate", volreq("VOLTRUS-VECTOR", "sha256:vector", AWARE)));
    expect(out.activation_file).toBe(VECTOR_INSTALLATION);
  });
});

describe("POST /admin/binding", () => {
  const admin = (env: Env, body: Record<string, unknown>, token = "admin-token") =>
    worker.fetch(
      new Request("https://activate.test/admin/binding", {
        method: "POST",
        body: JSON.stringify(body),
        headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      }),
      { ...env, ADMIN_TOKEN: "admin-token" } as Env
    );

  it("records the binding of a key before its first activation", async () => {
    const t = setup({});
    const res = await admin(t.env, { license_key: KEY, binding: "installation" });
    expect(res.status).toBe(200);
    const write = t.bindings.calls.find((c) => c.sql.startsWith("INSERT INTO license_binding_modes"));
    expect(write?.args).toEqual([KEY, "installation"]);
  });

  it("upper-cases a console code", async () => {
    const t = setup({});
    await admin(t.env, { license_key: " vlt-aaaaa-bbbbb ", binding: "installation" });
    expect(t.bindings.calls.find((c) => c.sql.startsWith("INSERT INTO license_binding_modes"))?.args).toEqual(["VLT-AAAAA-BBBBB", "installation"]);
  });

  it("refuses to switch a key active on a device bound the other way", async () => {
    const hw: Binding = { fingerprint_hash: FP, revoked: 0, tier: "enterprise", device_limit: null };
    const res = await admin(setup({ binding: hw }).env, { license_key: KEY, binding: "installation" });
    expect(res.status).toBe(409);
    const inst: Binding = { ...hw, fingerprint_hash: DEVICE };
    expect((await admin(setup({ binding: inst }).env, { license_key: KEY, binding: "hardware" })).status).toBe(409);
    const seats = await admin(setup({ seatDevices: [FP] }).env, { license_key: "VLT-AAAAA-BBBBB", binding: "installation" });
    expect(seats.status).toBe(409);
    // Same direction, or a revoked binding, is fine.
    expect((await admin(setup({ binding: inst }).env, { license_key: KEY, binding: "installation" })).status).toBe(200);
    expect((await admin(setup({ binding: { ...hw, revoked: 1 } }).env, { license_key: KEY, binding: "installation" })).status).toBe(200);
  });

  it("needs the admin token and a known binding", async () => {
    expect((await admin(setup({}).env, { license_key: KEY, binding: "installation" }, "wrong")).status).toBe(401);
    expect((await admin(setup({}).env, { license_key: KEY, binding: "cluster" })).status).toBe(400);
    expect((await admin(setup({}).env, { binding: "installation" })).status).toBe(400);
  });
});

describe("helpers", () => {
  it("installationAware and cleanInstallationId", () => {
    expect(installationAware(["installation_binding"])).toBe(true);
    expect(installationAware(["site_support"])).toBe(false);
    expect(installationAware(undefined)).toBe(false);
    expect(cleanInstallationId(INSTALLATION_ID)).toBe(INSTALLATION_ID);
    expect(cleanInstallationId(INSTALLATION_ID.toUpperCase())).toBeNull();
    expect(cleanInstallationId(`${INSTALLATION_ID}\n`)).toBeNull();
    expect(cleanInstallationId(42)).toBeNull();
  });
});

const VECTOR_OLD_FORMAT =
  "Vk9MQUNUAXsidmVyc2lvbiI6MiwibGljZW5zZV9rZXkiOiJWT0xUUlVTLVZFQ1RPUiIsImZpbmdlcnByaW50X2hhc2giOiJzaGEyNTY6dmVjdG9yIiwiaXNzdWVkX2F0IjoiMjAyNi0xMC0yOFQwMDowMDowMC4wMDBaIiwiZXhwaXJlc19hdCI6bnVsbCwidGllciI6ImludGVncmF0b3IiLCJkZXZpY2VfbGltaXQiOm51bGwsInNpZ25hdHVyZSI6IjA3ZjUwMWNlYzk2MjU1ZTM5ZmZlOThmZWE1Y2ViOTNhZDczNGI0OWVlZTVmNDZhMGY3ZWM2Mjc3NWNlMDJlN2ZkODIwNWIwMzYxYmU1NjA2NTg2ZTExMDU3MTI0ZTdjNDE2MzdjYjQyMTNlOTBmZmIxMjZiMGY0YmIyNzZlNDA2In0=";
const VECTOR_INSTALLATION =
  "Vk9MQUNUAXsidmVyc2lvbiI6MiwibGljZW5zZV9rZXkiOiJWT0xUUlVTLVZFQ1RPUiIsImZpbmdlcnByaW50X2hhc2giOiJzaGEyNTY6dmVjdG9yIiwiaXNzdWVkX2F0IjoiMjAyNi0xMi0wN1QwMDowMDowMC4wMDBaIiwiZXhwaXJlc19hdCI6bnVsbCwidGllciI6ImVudGVycHJpc2UiLCJkZXZpY2VfbGltaXQiOm51bGwsImJpbmRpbmciOiJpbnN0YWxsYXRpb24iLCJpbnN0YWxsYXRpb25faWQiOiIwYjBlOGE1Yy0xZjNhLTRmNmUtOWQwYS01ZDFkOGY0YzdhMTEiLCJzaWduYXR1cmUiOiJiMzk0ZjExNDkzZTkzZDU1MTAxNTE0M2FmNDU1YWE2MmUwYTg1MmI3OTUyNmQyNzg2OTlkYzRjMDc4NzEyOWMwOWZiNWFmMzA5ZmVhMGRmMjMzMmE4NDJiOTU2M2I4Zjk3NWNhZTA1MGYyMjQxM2NjNzFiOTcyM2ZkNDhjNWYwMyJ9";
