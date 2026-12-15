// Drip emails: render only (nothing is sent), and the cross-sell never points at the retired MacTools page.
import { describe, expect, it } from "vitest";
import { BUNDLE_URL, CROSS_SELL, CROSS_SELL_FALLBACK, renderDay0, renderDay3, renderDay10 } from "../src/email";
import type { Env } from "../src/env";

const env = { POLAR_WEBHOOK_SECRET: "test-secret", EMAIL_PUBLIC_BASE: "https://activate.voltrus.id" } as unknown as Env;
const TO = "buyer@example.com";

function all(m: { subject: string; html: string; text: string }): string {
  return `${m.subject}\n${m.html}\n${m.text}`;
}

describe("drip emails", () => {
  it("never mention MacTools", async () => {
    for (const product of ["modbus-poll", "some-unknown-app"]) {
      for (const render of [renderDay0, renderDay3, renderDay10]) {
        expect(all(await render(env, TO, product))).not.toMatch(/mactools/i);
      }
    }
  });

  it("day 3 falls back to the Explorers page for a product without its own pairing", async () => {
    const m = await renderDay3(env, TO, "some-unknown-app");
    expect(CROSS_SELL_FALLBACK.url).toBe("https://voltrus.id/explorers/");
    expect(m.html).toContain('href="https://voltrus.id/explorers/"');
    expect(m.text).toContain("Voltrus Explorers");
  });

  it("day 3 uses the product's own pairing when there is one", async () => {
    const m = await renderDay3(env, TO, "s7-explorer");
    expect(m.html).toContain('href="https://voltrus.id/opcua-explorer/"');
    expect(m.text).toContain("OPC UA Explorer");
  });

  it("day 10 links the Explorers page", async () => {
    const m = await renderDay10(env, TO, "modbus-poll");
    expect(BUNDLE_URL).toBe("https://voltrus.id/explorers/");
    expect(m.html).toContain(`href="${BUNDLE_URL}"`);
    expect(m.html).toContain("Browse Voltrus Explorers");
    expect(m.text).toContain(BUNDLE_URL);
  });

  it("cross-sell links stay on voltrus.id and skip retired products", () => {
    const retired = /mactools|voltrus-alerts|sqltui|postgrestui|mssqltui|serial-monitor/;
    for (const entry of Object.values(CROSS_SELL)) {
      expect(entry.url).toMatch(/^https:\/\/voltrus\.id\/[a-z0-9-]+\/$/);
      expect(entry.url).not.toMatch(retired);
    }
  });
});
