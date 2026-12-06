# Perpetual fallback licence (2026-12-06)

The SCADA add-on is sold per site, yearly (Integrator $249, Enterprise $999) or monthly ($19, $79, for pilots). Lifetime keys are no longer
sold; lifetime and legacy keys already sold keep full rights and are not affected by anything below.

After 12 paid months on one key (one yearly payment, or 12 consecutive monthly ones) the site keeps the add-on forever on every SCADA build
released on or before the end of its paid coverage. Renewing buys newer versions and support. Before 12 paid months a lapsed subscription
ends the add-on after the 7 day grace: the site runs free Core.

## Pieces

| Where | What |
|---|---|
| voltrus-console (migration 0092) | Records every paid subscription period, computes the cutoff per subscription with the Tools Pro rule engine, exposes `scada_fallback (license_code, fallback_until ms)` on CONSOLE_DB |
| `worker/license-activate/src/fallback.ts` | Reads `scada_fallback`, signs `fallback_until` (Unix seconds) after the per-site fields, only for clients listing the `fallback` feature. Keeps signing a key Polar revoked at the end of its subscription (or an expired console licence) for its bound device when it has a fallback |
| `enterprise/build.rs` | Bakes `VOLTRUS_RELEASED_AT` (Unix seconds) into the binary: `VOLTRUS_RELEASED_AT`, else `SOURCE_DATE_EPOCH`, else the commit time of HEAD (the release commit), else the build time |
| `enterprise/src/licensing/verification.rs` | After `expires_at` + grace: `Valid` (no countdown) when `fallback_until` is set and the build was released on or before it; else `Expired` with "Your licence covers versions released up to <date>; renew to use this version's add-on features." |
| `enterprise/src/licensing/request.rs` | Requests list the `fallback` feature |

Builds before v0.55.0 do not list the feature, so they never receive `fallback_until` and behave as before (a lapsed key falls back to
Core); v0.55.0 and later builds released before a site's cutoff are covered.

Tests: `licensing::tests::key_past_its_paid_year_runs_a_pre_cutoff_build_with_add_ons_and_a_post_cutoff_build_as_core`, the shared wire
vector (`worker_issued_fallback_activation_verifies_with_its_cutoff` here, `test/fallback.test.ts` in the worker).
