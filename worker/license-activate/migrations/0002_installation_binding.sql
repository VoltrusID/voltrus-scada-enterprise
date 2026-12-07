-- Installation-bound licences (robust-infra S6; voltrus-licenses D1, binding DB).
--
-- How a key is bound, chosen when the licence is issued (POST /admin/binding). A key without a row is bound to
-- hardware, as every key was before this migration, so the table starts empty and nothing changes for existing
-- keys. The previous worker version never reads it. Apply this BEFORE deploying the worker that reads it:
--   bunx wrangler d1 migrations apply voltrus-licenses --remote
-- (The worker treats a missing table as "every key is hardware-bound", so the order is not critical.)
--
-- For an installation-bound key the bound device (license_bindings.fingerprint_hash for Polar keys, the console
-- seat's device_id for VLT keys) is "installation:<installation id>" instead of a fingerprint hash.
CREATE TABLE IF NOT EXISTS license_binding_modes (
  license_key TEXT PRIMARY KEY,   -- as the host sends it: upper-cased VLT-* code, or the Polar key string
  binding TEXT NOT NULL CHECK (binding IN ('hardware', 'installation')),
  set_at DATETIME DEFAULT CURRENT_TIMESTAMP
);
