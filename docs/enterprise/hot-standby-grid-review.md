# Review: hot standby from a grid telecontrol point of view

Status: review, 2026-12-07, against `master` at bd1f764. Findings and recommendations only; nothing is
changed.

Scope:
- The infra side of HA (probes, drain, migrations, Helm pair, pod labels) is on branch `feat/robust-infra`
  in this repo and in voltrus-scada (`docs/plans/robust-infra.md` there). That plan explicitly does not
  change leader election (`robust-infra.md:65-66`). The findings below on election, fencing and lease
  timing (H1–H3) are for that work's owners to weigh; they are not proposals to change it here.
- The data-path review is voltrus-scada `docs/research/grid-protocol-review.md`.
- The IEC 104 driver's redundancy rules are voltrus-scada `docs/specs/iec104-driver.md` section 5.

Reference: the control-centre lab's front ends (`control-centre-infra-lab/app/ccl/fe.py`). There, a
PostgreSQL advisory lock is the arbiter, the lease is 6 s on DB time, and a stale holder is fenced with
`pg_terminate_backend`. Measured takeover is 8–10 s including 104 reconnect and GI.

## Summary

| # | Finding | Severity |
|---|---|---|
| H1 | Without a witness (the default), a broken pair link gives two active nodes that both poll and both write to devices until the link heals | **high** for any site with controls; documented, but the default |
| H2 | Arbiter path: the primary checks its lease end only when a renewal attempt fails, so the margin against the standby's takeover depends on timeouts | medium (analysis, not tested) |
| H3 | One arbiter outage fences the primary and blocks promotion: control stops | medium; a design trade-off to state in the docs |
| H4 | Protocol-level fencing is incomplete: DNP3 and MQTT writes not refused by the driver; a command in flight at demotion continues | medium (fix in core, R7) |
| H5 | Warm standby (`standby_polling`) makes the devices see two clients; protocols with one-master or one-started-connection rules behave differently | medium (design guidance) |
| H6 | Takeover leaves a history and event gap and no marker; live values are not replicated | low–medium |

## H1. No witness means dual active on a partition

- Default config is `witness: None` (`voltrus-scada/src/models/config_types.rs:807-808`).
- On loss of the link, the standby promotes after `failover_timeout` (3 s by default) plus a quick probe
  (`enterprise/src/ha/node.rs:865-896`).
- The primary never steps down for losing its standby (`node.rs:905-907`).
- Both nodes then run pollers and accept commands. The epochs settle it when the link heals, and the
  loser's writes during the split are discarded by a full sync (`node.rs:497-519,534-562`). The doc says
  so (`docs/enterprise/hot-standby.md:102,192-194`).
- For grid devices, "both write" means two masters commanding the same breaker. For 104 it means two
  started connections where the station allows it.
- `tcp`/`http` witnesses don't close this: with both nodes healthy and only the pair link broken, both can
  still go active (`enterprise/src/ha/witness.rs:16-22`).

**Recommendation** (documentation and defaults, no mechanism change):
- for sites with any writable telecontrol tag (DNP3, 104), require `witness.kind: arbiter`: refuse to
  start the pair otherwise, or show a red banner;
- say plainly in `hot-standby.md` that without the arbiter, split-brain is resolved after the fact, not
  prevented.

## H2. Lease timing in the arbiter path

The intent is that "the holder always stops no later than the arbiter lets another node start"
(`witness.rs:24-26`). The code:

- The primary renews once per heartbeat in the monitor loop (`node.rs:909-912`).
- On success it sets `lease_until = sent + ttl × 3/4` (`node.rs:921`).
- It checks expiry **only in the error branch of a renewal** (`node.rs:932-938`).
- Each attempt can block for `2 × timeout_ms`, 3 s by default (`witness.rs:468`).

**Case: blackhole partition** (packets dropped), default timings:
- Last good renewal at T0. The arbiter frees the lease at about T0 + 3 s.
- The renewal sent at T0 + 1 s fails at about T0 + 4 s, so the old primary fences at about T0 + 4 s, about
  1.75 s after its own `lease_until` (T0 + 2.25 s).
- The standby can be granted the lease from about T0 + 3 s. Its detection (3 s silence) plus the
  monitor tick (≤ 0.25 s) plus the quick probe (≤ 2 s, `node.rs:846`) usually make that later than
  T0 + 4 s.
- Whether the two overlap therefore depends on the probe delay and `timeout_ms`:
  - with the defaults the margin is about 1 s;
  - with `timeout_ms ≥ 2000` the window can open;
  - at 3000 ms the two can overlap by about 1.75 s.

This is my reading of the code. It is **not covered by a test**: `enterprise/tests/ha_pair.rs` tests a cut
pair link with both nodes reaching the arbiter (`ha_pair.rs:1050-1069`) and an arbiter outage
(`ha_pair.rs:1081-1090`), but not a one-sided blackhole. Its dual-active check reads the API flags
(`ha_pair.rs:1112-1118`), not device writes.

**Recommendation** (for the HA owners; not changed here):
1. a timer that fences at `lease_until` independently of renewal attempts;
2. a test with a one-sided blackhole between the primary and the arbiter, at default and at maximum
   `timeout_ms`;
3. a dual-write detector in the pair test: a simulated device that records which node wrote, instead of
   API flags.

The lab's lease is checked by the *standby* on DB time before fencing (`fe.py:137-148`), a different
trade-off that also depends on a single arbiter.

## H3. The arbiter as a single point of control loss

- An arbiter outage fences the primary, and the standby does not take over (`ha_pair.rs:1081-1090`). That
  is the safe choice: no split-brain, but no control.
- The lab has the same property: its single PostgreSQL is arbiter and SPOF; its docs note that real
  systems use a quorum (`control-centre-infra-lab/docs/01-grid-system.md:151-154`).

**Recommendation:**
- document it in `hot-standby.md`;
- alarm on arbiter loss *before* it costs control: the primary keeps a lease for 2.25 s, so an arbiter
  that is down for longer than that stops control. The witness status is already tracked
  (`node.rs` `set_witness`); raise it as a system alarm on the active node;
- a pair of arbiters or a quorum is a larger design, out of scope.

## H4. Protocol-level fencing

When a node is demoted, `go_passive` sets `node_role` passive and releases pollers unless `standby_polling`
is on (`node.rs:566-572`; `voltrus-scada/src/poller_manager.rs:339-348`). Gaps:

- DNP3 and MQTT writes have no driver-level `is_active()` check (voltrus-scada review R7). A DNP3 SBO in
  flight at demotion continues.
- No protocol-level "let go": DNP3 has no equivalent, but 104 does (STOPDT). The 104 driver spec sends
  STOPDT on demotion before releasing.
- Commands carry no node identity to the device. For 104, the originator address can carry it; the driver
  spec proposes it so station logs show which node commanded.

## H5. Warm standby and device-side rules

`standby_polling: true` keeps pollers running read-only on the standby (`voltrus-scada/src/node_role.rs:63-66`;
`config_types.rs:784-787`), so devices see two clients. Per protocol:

| Protocol | Two clients OK? | Guidance |
|---|---|---|
| Modbus TCP, OPC UA, S7, BACnet | usually (connection limits apply) | fine; count connections against device limits |
| DNP3 | often **no**: many outstations accept one master per address/port, and a second session can steal the first or be refused; the core notes this already (`voltrus-scada/src/dnp3/commands.rs:51-82`). Event polling from two masters also splits the event stream: each confirm clears events the other never sees | recommend `standby_polling` **off** for DNP3 devices (per-device opt-out needed), or a second outstation association if the device supports it |
| IEC 104 | yes, by design, in a **redundancy group**: one started, others stopped | standby holds a stopped connection; no data until promotion (driver spec 5.2) |
| IEC 61850 MMS | yes (several associations; unbuffered reports per client; buffered RCBs are reserved by one client) | standby must not reserve or enable BRCBs |

**Recommendation:** make `standby_polling` per device (or per protocol) instead of global, with DNP3
defaulting off and 104 meaning "stopped connection".

## H6. Takeover gap

- The new active node starts pollers from scratch. Live values are not replicated, and history has a gap
  of about the failover time (`docs/enterprise/hot-standby.md:177-178`).
- For telecontrol, the integrity poll / GI after takeover restores states, but intermediate events in the
  gap may be lost unless the device buffers them per connection.

**Recommendation:** write a "takeover" marker event (start and end time, old and new node, epoch) into the
SOE/events table proposed in the core review (R1), so post-event analysis knows the record may be
incomplete there.

## What the tests cover

- `enterprise/client/tests/ha.test.ts` covers only the banner text (`ha.test.ts:15-45`).
- The real coverage is `enterprise/tests/ha_pair.rs`:
  - lifecycle, `kill -9`, switchover;
  - partition with an arbiter;
  - licence pairing.

  It uses a 200 ms heartbeat, 5 missed and 50 ms sync (`ha_pair.rs:97`), not the defaults.
- Not covered:
  - no-witness split-brain;
  - `tcp`/`http` witnesses;
  - one-sided partitions;
  - blackholes;
  - `standby_polling`;
  - device writes during a split;
  - DNP3/MQTT write protection.

A pair test with a simulated DNP3 outstation (and, later, the 104 simulator with a redundancy group) that
records *which node* wrote would turn H1, H2 and H4 from analysis into measurements.
