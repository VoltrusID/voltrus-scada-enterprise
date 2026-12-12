# Health-based switchover on two machines

[`two_host.py`](two_host.py) runs a hot standby pair on two real machines and pulls the active
node's device connection. It needs Python 3.8+ on both machines and ssh to the second one.

- **Nodes:** `voltrus-ha-test-node` builds (`cargo build --release --features ha-test-node --bin
  voltrus-ha-test-node`). They are the real add-on and HA code with a stub Enterprise licence.
  The HA link runs between the two machines (heartbeat 500 ms, failover after 6 missed, no witness).
- **Device:** each machine runs [`sim.py`](sim.py), a Modbus TCP simulator on 127.0.0.1:15020.
  The pair's one device points at 127.0.0.1:15020, so each node polls and probes the simulator on
  its own machine.
- **Pulling the connection:** the active node's simulator process is stopped by the PID recorded
  when it was started. The node's TCP connection to the device is then refused, while the other
  machine's simulator keeps answering. Nothing else is touched (no sudo, no firewall).
- **Health settings:** `margin: 30`, `hold_secs: 10`, `hold_down_secs: 60` (shorter than the 300 s
  default, so the run can check the hand-back), `probe_interval_ms: 2000`.

Timeline:
1. The pair starts and streams; the device is created on the primary.
2. Flapping link on the primary: its simulator is stopped for 6 s and runs for 4 s, 6 times.
3. The primary's simulator is stopped for good.
4. Two minutes with that device still down.
5. The simulator is back, and the run watches for 90 s with both nodes healthy (past the hold-down).

A sampler reads `GET /api/v1/ha/status` on both nodes every 250 ms.

```bash
python3 two_host.py --bin-a <binary here> --dir-a <empty dir here> --remote user@host \
  --bin-b <binary there> --dir-b <empty dir there> --addr-a <this machine> --addr-b <other> \
  [--swap] [--keep] --out result.json
```

`--swap` starts the remote machine as the primary. `--keep` leaves both nodes and simulators
running at the end (their PIDs go to `<out>.pids`).

Results of 2026-12-12 (a Linux box and an M1 MacBook Air on one LAN, over Tailscale):
[`results-2026-12-12/`](results-2026-12-12/), summarized in
[docs/enterprise/hot-standby.md](../../docs/enterprise/hot-standby.md#measured-on-two-machines).
Run 1 used an earlier revision of the script with the same timeline, which names the nodes A and B
instead of P and S.
