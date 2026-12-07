# Plan: robust infrastructure (Enterprise part)

The plan, the gaps with evidence and the measurements are in Core:
`core/docs/plans/robust-infra.md` and `core/docs/benchmarks/upgrade-availability.md` (VoltrusID/voltrus-scada,
branch `feat/robust-infra`). This file lists what the Enterprise add-on changes and what is still open.

## Done (branch `feat/robust-infra`)

- **Pod role label** (`enterprise/src/ha/kube.rs`, `VOLTRUS_HA_LABEL_POD=1`). Each node labels its own
  pod `voltrus.io/role=active|standby` at start and at every role change. A node that takes over also
  labels its partner `standby` (`HA_PEER_POD`, set by the image's entrypoint). A frozen former active
  node cannot remove its own label, and the Core chart's `voltrus` Service selects the label.
  - Measured, active node frozen for 40 s: before the partner label, timeouts lasted the whole freeze
    (18 failed probes); after it, 4 failed probes, all within 6.3 s of the freeze.
- **Reconnect on demotion** (`node.rs` `go_passive`). Browsers get WebSocket close 1012 and reconnect
  through the Service to the new active node.
- **Schema ledger tables are node-local** (`store.rs`). `schema_migrations` and `schema_versions`
  describe each node's own database file.
- **The Enterprise version** is reported in `x-voltrus-version` and readiness (`lib.rs`).
- **`core` bumped** to the Core branch (readiness, drain, ledger, historian buffer).

## Grid review H1–H3 (docs/enterprise/hot-standby-grid-review.md on spec/grid-protocols)

- **H2 fixed:** a lease watchdog (`node.rs` `run_lease_watchdog`) fences the primary at its lease end
  on its own clock, independent of a renewal that hangs. New test
  `an_isolated_primary_stops_at_its_lease_end_even_while_a_renewal_hangs` (black hole between the
  primary and the arbiter and on the pair link, lease 1 s, `timeout_ms` 3000): 86 of 201 dual-active
  samples before, 0 of 128 after.
- **H1:** documented in `hot-standby.md` (no witness = split-brain resolved afterwards) and a start-up
  warning when HA runs without an arbiter; the Helm chart's pair mode uses an arbiter by default.
  Refusing to start without an arbiter when writable telecontrol tags exist is not done (it needs the
  driver-side notion of "writable tag").
- **H3:** documented (arbiter loss stops control, by design). The system alarm on witness loss is not
  built.
- Not covered yet (H2 recommendation 3): a device-side dual-write detector in the pair test.

## Open

- **E1, `deploy/deploy.sh`.**
  - It checks `/api/health`, which does not exist, and the SPA fallback answers 200 for it, so the
    check always passes.
  - It has no rollback.
  - Plan: check `/api/v1/health/ready`, keep `/opt/voltrus.prev`, roll back when not ready within
    60 s, and for a pair run standby first, then switchover, then the other node.
- **Licence in containers and pods (S6).** Decided 2026-12-07: installation-bound licences, chosen
  when the licence is issued; hardware binding stays the default.
  - Needed in this repo: an installation id in the database, the activation request carrying it, the
    worker (`worker/`) signing `binding: installation`, and verification of the new fields. Old
    licences must keep verifying unchanged.
  - Not started: it changes the activation worker and the offline signer too, and should be its own
    reviewed change.
- **`compliance_hooks` test.** It fails with Core v0.55 (`password_change_required` 403 where the test
  expects 428). It fails the same way on `master` with Core `main`, so it is a Core v0.54 → v0.55
  change, not this branch.
