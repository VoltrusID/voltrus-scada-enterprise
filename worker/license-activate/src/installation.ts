// Installation-bound licences (robust-infra S6, decided 2026-12-07).
//
// A key is bound to hardware (the SCADA host's fingerprint) unless it was issued with installation binding.
// Then the activation is signed over the installation id the host sends: a random id the host keeps in its
// database (enterprise_installation; a hot standby pair shares one), so a container or Kubernetes pod that
// moves to other hardware keeps its licence.
//
// The choice is made when the licence is issued, per key, in license_binding_modes (voltrus-licenses D1,
// migrations/0002_installation_binding.sql), set with POST /admin/binding before the key's first activation.
// A key without a row is hardware-bound, exactly as before.
//
// The bound device of an installation-bound key is "installation:<id>": stored in license_bindings
// .fingerprint_hash (Polar keys) or as the console seat's device_id (VLT keys), so activation, renewal,
// seat counting and the "bound to a different device" refusal work the same for both bindings.
//
// The signed activation gets `binding: "installation"` and `installation_id` after every other field, only
// for a client that lists the "installation_binding" feature: an older SCADA build re-serialises the payload
// without fields it does not know and would reject the signature. Such a client is refused for an
// installation-bound key (code installation_binding_unsupported) instead of being bound to its hardware.
import type { Env } from "./env";

export const FEATURE_INSTALLATION_BINDING = "installation_binding";
export const BINDING_HARDWARE = "hardware";
export const BINDING_INSTALLATION = "installation";
export type BindingMode = typeof BINDING_HARDWARE | typeof BINDING_INSTALLATION;

export const BINDING_MODE_SQL = "SELECT binding FROM license_binding_modes WHERE license_key = ?";

/** Prefix of the bound device of an installation-bound key. A fingerprint hash never has it ("sha256:..."). */
export const INSTALLATION_DEVICE_PREFIX = "installation:";

const INSTALLATION_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

/** True when the client can verify an installation-bound activation. */
export function installationAware(features: unknown): boolean {
  return Array.isArray(features) && features.includes(FEATURE_INSTALLATION_BINDING);
}

/** An installation id as the SCADA host creates it (lower-case UUID), or null. */
export function cleanInstallationId(raw: unknown): string | null {
  return typeof raw === "string" && INSTALLATION_ID.test(raw) ? raw : null;
}

export function installationDevice(installationId: string): string {
  return INSTALLATION_DEVICE_PREFIX + installationId;
}

/**
 * How a key was issued. No row (or a database without the table, before the migration) is hardware. Any other
 * read error throws: signing an installation-bound key to the hardware would bind it to the wrong thing.
 */
export async function readBindingMode(env: Env, licenseKey: string): Promise<BindingMode> {
  try {
    const row = await env.DB.prepare(BINDING_MODE_SQL).bind(licenseKey).first<{ binding: string }>();
    return row?.binding === BINDING_INSTALLATION ? BINDING_INSTALLATION : BINDING_HARDWARE;
  } catch (e) {
    if (e instanceof Error && /no such table/i.test(e.message)) return BINDING_HARDWARE;
    throw e;
  }
}
