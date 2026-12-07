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
    (18 failed probes); after it, 4 failed probes per run, all within 6.3 s of the first one.
- **Reconnect on demotion** (`node.rs` `go_passive`). Browsers get WebSocket close 1012 and reconnect
  through the Service to the new active node.
- **Schema ledger tables are node-local** (`store.rs`). `schema_migrations` and `schema_versions`
  describe each node's own database file.
- **The Enterprise version** is reported in `x-voltrus-version` and readiness (`lib.rs`).
- **`core` bumped** to the Core branch (readiness, drain, ledger, historian buffer).
- **E1, `deploy/deploy.sh`.** Readiness on `/api/v1/health/ready` (the old `/api/health` check was
  answered 200 by the SPA fallback, so it always passed), `/opt/voltrus.prev` kept and restored when
  the new install is not ready within 60 s, and `--pair` upgrades standby, switchover, old primary.
  `deploy/tests/deploy_test.sh` (fake sudo, systemctl, curl, ssh): 36 passed, 0 failed.

## Grid review H1–H3 ([docs/enterprise/hot-standby-grid-review.md](../enterprise/hot-standby-grid-review.md))

- **H2 fixed:** a lease watchdog (`node.rs` `run_lease_watchdog`) fences the primary at its lease end
  on its own clock, independent of a renewal that hangs. New test
  `an_isolated_primary_stops_at_its_lease_end_even_while_a_renewal_hangs` (black hole between the
  primary and the arbiter and on the pair link, lease 1 s, `timeout_ms` 3000): 86 of 201 dual-active
  samples before, 0 of 128 after.
- **H1 done:** a pair whose witness is not an arbiter (none, `tcp`, `http`) refuses to start when any
  tag's write policy says `writable` (`data_sources.writable`, the Core gate every device write passes
  through), naming the tags. Opt-out: `ha.allow_writes_without_arbiter: true` (read by the add-on from
  the config file, since Core's `ha:` struct has no field for it and Core is unchanged) or
  `VOLTRUS_HA_ALLOW_WRITES_WITHOUT_ARBITER=1`. Read-only pairs start as before. Checked at start only:
  a tag made writable while the pair runs is caught at the next restart. Tests: unit tests in
  `boot.rs`, `a_pair_with_writable_tags_needs_an_arbiter_or_the_opt_out` in `ha_pair.rs`.
- **H3 done:** the node that consults the witness raises a critical `event` alarm, source
  `ha:witness`, through Core's alarm table, WebSocket and notification rules when the witness stops
  answering, and resolves it when it answers again (`ha/alarm.rs`, `node.rs` `run_witness_alarm`).
  `a_partition_never_produces_two_primaries_with_an_arbiter` checks raise and clear: alarm open 595 and
  729 ms after the arbiter stopped (2 runs). Not handled: a stale alarm that a demoted node left open stays
  open on the new active node until that node's own witness state changes.
- **H2 recommendation 3 done:** the isolated-primary test now runs a fake Modbus device that records
  which node process sent each write. Three runs: old primary 6 writes (last 480 / 473 / 474 ms
  after the cut), standby 5 (first 1060 / 1088 / 1485 ms), none of the old primary after the standby's first, one
  change of writer. The command queue writes at most once per device per 500 ms, which bounds the
  resolution.

## Open

- **Licence in containers and pods (S6).** Decided 2026-12-07: installation-bound licences, chosen
  when the licence is issued; hardware binding stays the default. **Built on
  this branch; the activation worker is not deployed.**
  - Installation id: a random UUID in `enterprise_installation` (`licensing/installation.rs`), created
    on first use. The table replicates, so a pair shares one id; the active node re-logs the row at
    every start (`runtime.rs`) and on promotion (`ha/node.rs`) so a pair that predates the table converges on its id.
  - Requests carry `installation_id` and list `installation_binding`. The worker records the binding
    per key (`license_binding_modes`, migration 0002, `POST /admin/binding`) and signs
    `binding: "installation"` + `installation_id` after every other field, only for such a client
    (older clients are refused with `installation_binding_unsupported`). The bound device of such a key
    is `installation:<id>`. The test signer (`examples/sign_activation.rs --installation-id`) does the
    same.
  - Verification: no binding field or `hardware` = the fingerprint check, unchanged; `installation` =
    the signed id must equal the database's id; anything else never verifies. Both fields are signed.
    Tests cover old-format fixtures, both bindings, mismatch and tampering, plus a worker vector
    shared by both suites.
  - DR: a restored backup keeps the id and the licence. A fresh database gets a new id and needs a
    rebind plus reactivation. `--reset-installation-id` exists for copies made for test systems. See
    `docs/enterprise/licensing.md`.
  - Left: apply migration 0002 to `voltrus-licenses` and deploy the worker, add binding to the admin
    and console issuing flows (today only the `/admin/binding` API), and run a test with a pod moved to
    another node in the lab.
- **`compliance_hooks` test.** It fails with Core v0.55 (`password_change_required` 403 where the test
  expects 428). It fails the same way on `master` with Core `main`, so it is a Core v0.54 → v0.55
  change, not this branch.
