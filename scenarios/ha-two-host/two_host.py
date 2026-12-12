#!/usr/bin/env python3
"""Health-based switchover on two real machines.

Node A runs on this machine, node B on a second one reached over ssh. Each
machine runs its own Modbus TCP simulator on 127.0.0.1:15020; the pair's one
device points at 127.0.0.1:15020, so each node polls and probes the simulator
on its own machine. "Pulling the device connection" of the active node means
stopping the simulator process on its machine (by the PID recorded when it was
started): its TCP connection to the device is refused from then on, while the
other machine's simulator keeps answering.

  python3 two_host.py --bin-a <test node binary here> --remote user@host \
      --bin-b <test node binary on the remote> --dir-b <work dir on the remote> \
      --addr-a <this machine's address seen from the remote> --addr-b <remote address> \
      --out result.json

The nodes are `voltrus-ha-test-node` builds (the real add-on and HA code with a
stub Enterprise licence). Timeline and what is recorded: README.md.
"""
import argparse
import http.cookiejar
import json
import os
import shlex
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
SECRET = "two-host-shared-secret-0123456789abcdef0123456789"
AUTH = "two-host-auth-secret-0123456789abcdef"
PASSWORD = "TwoHost-Test-2026!"
HEALTH = {"margin": 30, "hold_secs": 10, "hold_down_secs": 60, "probe_interval_ms": 2000}


def config(name, role, http_port, peer):
    h = "".join(f"    {k}: {v}\n" for k, v in HEALTH.items())
    return f"""server_port: {http_port}
server_host: "0.0.0.0"
db_path: "data.db"
persist_interval_secs: 1
cookie_secure: false
auth_secret: "{AUTH}"
ha:
  enabled: true
  role: {role}
  node_id: {name}
  bind_address: "0.0.0.0:7911"
  peer_address: "{peer}:7911"
  heartbeat_interval_ms: 500
  failover_after_missed: 6
  sync_interval_ms: 100
  shared_secret: "{SECRET}"
  health:
    enabled: true
{h}"""


class Remote:
    def __init__(self, target):
        self.target = target

    def run(self, cmd, check=True):
        r = subprocess.run(["ssh", "-o", "ConnectTimeout=10", self.target, cmd],
                           capture_output=True, text=True, timeout=60)
        if check and r.returncode != 0:
            raise SystemExit(f"remote: {cmd}\n{r.stderr}")
        return r.stdout.strip()

    def put(self, text, path):
        subprocess.run(["ssh", self.target, f"cat > {shlex.quote(path)}"], input=text,
                       text=True, check=True, timeout=60)


class Host:
    """Start and stop processes on one machine, keeping their PIDs."""

    def __init__(self, name, remote, workdir):
        self.name, self.remote, self.dir = name, remote, workdir
        self.local = {}

    def sh(self, cmd):
        if self.remote:
            return self.remote.run(cmd)
        return subprocess.run(cmd, shell=True, capture_output=True, text=True, check=True).stdout.strip()

    def start(self, argv, log):
        """Start in the background, return the PID."""
        if self.remote:
            cmd = f"cd {shlex.quote(self.dir)} && nohup {' '.join(map(shlex.quote, argv))} >> {log} 2>&1 & echo $!"
            return int(self.remote.run(cmd))
        p = subprocess.Popen(argv, cwd=self.dir, stdout=open(Path(self.dir) / log, "ab"),
                             stderr=subprocess.STDOUT, start_new_session=True)
        self.local[p.pid] = p
        return p.pid

    def kill(self, pid, sig="TERM"):
        if self.remote:
            self.remote.run(f"kill -{sig} {pid}", check=False)
        else:
            try:
                os.kill(pid, getattr(signal, "SIG" + sig))
                self.local[pid].wait(10)
            except (ProcessLookupError, KeyError):
                pass


class Api:
    def __init__(self, base):
        self.base = base
        self.jar = http.cookiejar.CookieJar()
        self.op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))
        self.cookie = None

    def call(self, method, path, body=None, timeout=3):
        req = urllib.request.Request(self.base + path, method=method,
                                     data=None if body is None else json.dumps(body).encode(),
                                     headers={"Content-Type": "application/json"})
        if self.cookie:
            req.add_header("Cookie", self.cookie)
        with self.op.open(req, timeout=timeout) as r:
            txt = r.read()
            return r.status, (json.loads(txt) if txt else None)

    def status(self):
        try:
            return self.call("GET", "/api/v1/ha/status")[1]
        except Exception:
            return None


def wait(what, within, f, every=0.25):
    end = time.time() + within
    while time.time() < end:
        v = f()
        if v:
            return v
        time.sleep(every)
    raise SystemExit(f"timed out: {what}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-a", required=True)
    ap.add_argument("--dir-a", required=True)
    ap.add_argument("--remote", required=True)
    ap.add_argument("--bin-b", required=True)
    ap.add_argument("--dir-b", required=True)
    ap.add_argument("--addr-a", required=True)
    ap.add_argument("--addr-b", required=True)
    ap.add_argument("--swap", action="store_true",
                    help="the remote machine starts as the primary (default: this one)")
    ap.add_argument("--keep", action="store_true", help="leave both nodes running at the end")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()

    remote = Remote(a.remote)
    local = Host("local", None, a.dir_a)
    far = Host("remote", remote, a.dir_b)
    Path(a.dir_a).mkdir(parents=True, exist_ok=True)
    if any(Path(a.dir_a).iterdir()):
        raise SystemExit(f"{a.dir_a} is not empty")
    remote.run(f"mkdir -p {a.dir_b} && test -z \"$(ls -A {a.dir_b})\"")
    sim = (HERE / "sim.py").read_text()
    (Path(a.dir_a) / "sim.py").write_text(sim)
    remote.put(sim, f"{a.dir_b}/sim.py")

    # P starts as primary, S as standby.
    if a.swap:
        P, S = far, local
        P.bin, S.bin = a.bin_b, a.bin_a
        P.addr, S.addr = a.addr_b, "127.0.0.1"
        P.peer, S.peer = a.addr_a, a.addr_b
    else:
        P, S = local, far
        P.bin, S.bin = a.bin_a, a.bin_b
        P.addr, S.addr = "127.0.0.1", a.addr_b
        P.peer, S.peer = a.addr_b, a.addr_a
    P.node, S.node = "node-p", "node-s"
    for h, role in ((P, "primary"), (S, "standby")):
        text = config(h.node, role, 3311, h.peer)
        if h.remote:
            remote.put(text, f"{h.dir}/config.yaml")
        else:
            (Path(h.dir) / "config.yaml").write_text(text)

    t0 = time.time()
    events = []

    def note(what, **kw):
        events.append({"t": round(time.time() - t0, 2), "what": what, **kw})
        print(f"[{events[-1]['t']:7.2f}] {what} {kw if kw else ''}", flush=True)

    machine = {id(local): f"local ({a.addr_a})", id(far): f"remote ({a.addr_b})"}
    note("roles", primary=machine[id(P)], standby=machine[id(S)])
    pids = {"sim_p": P.start(["python3", "sim.py"], "sim.log"),
            "sim_s": S.start(["python3", "sim.py"], "sim.log")}
    note("simulators started", **pids)
    pids["node_p"] = P.start([P.bin, "config.yaml"], "node.log")
    api_p = Api(f"http://{P.addr}:3311")
    wait("primary up", 60, lambda: _up(api_p))
    old = wait("password file", 30, lambda: P.sh(f"cat {P.dir}/initial-admin-password 2>/dev/null || true").strip())
    api_p.call("POST", "/api/v1/auth/login", {"username": "admin", "password": old})
    api_p.call("POST", "/api/v1/auth/change-password", {"old_password": old, "new_password": PASSWORD})
    api_p = login(f"http://{P.addr}:3311")
    wait("P primary", 30, lambda: (s := api_p.status()) and s["role"] == "primary" and s["active"])
    s, _ = api_p.call("POST", "/api/v1/modbus-devices", {
        "id": "plc", "name": "PLC", "ip": "127.0.0.1", "port": 15020, "interval_ms": 500,
        "registers": [{"name": "temp", "address": 0, "register_type": "float32"}]})
    note("device created on the primary", status=s)
    pids["node_s"] = S.start([S.bin, "config.yaml"], "node.log")
    note("nodes started", node_p=pids["node_p"], node_s=pids["node_s"])
    api_s = Api(f"http://{S.addr}:3311")
    api_s.cookie = api_p.cookie  # same auth_secret, same users
    wait("S streaming", 120, lambda: (s := api_s.status()) and s["role"] == "standby"
         and s["sync_state"] == "streaming" and s["can_take_over"])
    wait("both scores 0 with the device counted", 90, lambda: (s := api_s.status()) and
         ((s.get("health") or {}).get("own") or {}).get("devices") == 1 and
         s["health"]["own"]["error"] == 0 and ((s["health"].get("peer") or {}).get("error") == 0))
    note("pair streaming, both healthy")

    samples = []
    stop = threading.Event()

    def sample():
        while not stop.is_set():
            t = round(time.time() - t0, 2)
            for name, api in (("P", api_p), ("S", api_s)):
                st = api.status()
                if st:
                    h = st.get("health") or {}
                    samples.append({"t": t, "node": name, "role": st["role"], "active": st["active"],
                                    "own": (h.get("own") or {}).get("error"),
                                    "peer": (h.get("peer") or {}).get("error"),
                                    "worse_for_ms": h.get("worse_for_ms"),
                                    "quiet_for_ms": h.get("quiet_for_ms")})
                else:
                    samples.append({"t": t, "node": name, "role": None})
            time.sleep(0.25)

    th = threading.Thread(target=sample, daemon=True)
    th.start()
    time.sleep(15)

    note("flapping starts on the primary (simulator stopped 6 s, running 4 s, 6 cycles)")
    for _ in range(6):
        P.kill(pids["sim_p"])
        note("primary's simulator stopped", pid=pids["sim_p"])
        time.sleep(6)
        pids["sim_p"] = P.start(["python3", "sim.py"], "sim.log")
        note("primary's simulator started", pid=pids["sim_p"])
        time.sleep(4)
    note("flapping ends")
    time.sleep(15)

    P.kill(pids["sim_p"])
    t_pull = time.time()
    note("primary's simulator stopped for good (device connection pulled)", pid=pids["sim_p"])
    sb = wait("S active", 60, lambda: (st := api_s.status()) and st["role"] == "primary" and st["active"] and st)
    t_switch = time.time()
    note("standby machine is primary and active", after_s=round(t_switch - t_pull, 2),
         reason=sb.get("failover_reason"))
    wait("old primary standby", 60, lambda: (st := api_p.status()) and st["role"] == "standby")
    note("old primary is standby")
    v = wait("new primary polls the device", 30, lambda: _online(api_s))
    t_poll = time.time()
    note("new primary polls the device", after_pull_s=round(t_poll - t_pull, 2), status=v)
    op = {"status_new_primary_at_switch": sb}

    time.sleep(120)
    note("2 min with the old primary's device down")
    pids["sim_p"] = P.start(["python3", "sim.py"], "sim.log")
    note("old primary's simulator started again", pid=pids["sim_p"])
    time.sleep(90)
    note("90 s with both healthy")

    stop.set()
    th.join()
    op["status_old_primary"] = api_p.status()
    op["status_new_primary"] = api_s.status()
    for k, path in (("audit_new_primary", "/api/v1/audit?limit=20"), ("alarms_new_primary", "/api/v1/alarms?limit=20")):
        try:
            op[k] = api_s.call("GET", path)[1]
        except Exception as e:
            op[k] = str(e)
    op["log_new_primary"] = S.sh(f"grep -E 'HA|health' {S.dir}/node.log | tail -25")
    op["log_old_primary"] = P.sh(f"grep -E 'HA|health' {P.dir}/node.log | tail -25")

    changes = []
    last = {}
    for smp in samples:
        if smp.get("role") is None:
            continue
        if smp["node"] in last and last[smp["node"]] != smp["role"]:
            changes.append({"t": smp["t"], "node": smp["node"], "from": last[smp["node"]], "to": smp["role"]})
        last[smp["node"]] = smp["role"]

    result = {"health_config": HEALTH, "primary_machine": machine[id(P)],
              "standby_machine": machine[id(S)], "events": events, "role_changes": changes,
              "switchover_after_pull_s": round(t_switch - t_pull, 2),
              "device_polled_on_new_primary_after_pull_s": round(t_poll - t_pull, 2),
              "operator_view": op, "samples": samples}
    Path(a.out).write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps({"switchover_after_pull_s": result["switchover_after_pull_s"],
                      "role_changes": changes}, indent=1))
    if a.keep:
        note("left running for screenshots", pids=pids)
        Path(a.out + ".pids").write_text(json.dumps(pids))
        return
    for k in ("node_p", "sim_p"):
        P.kill(pids[k])
    for k in ("node_s", "sim_s"):
        S.kill(pids[k])
    note("all stopped", pids=pids)


def _up(api):
    try:
        return api.call("GET", "/api/v1/health")[0] == 200
    except Exception:
        return False


def login(base):
    api = Api(base)
    req = urllib.request.Request(base + "/api/v1/auth/login", method="POST",
                                 data=json.dumps({"username": "admin", "password": PASSWORD}).encode(),
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=5) as r:
        for h in r.headers.get_all("Set-Cookie") or []:
            if h.startswith("voltrus_token="):
                api.cookie = h.split(";")[0]
    return api


def _online(api):
    try:
        _, devs = api.call("GET", "/api/v1/modbus-devices/status")
    except Exception:
        return None
    for d in devs or []:
        if d.get("device_id") == "plc" and str(d.get("status", "")).lower() in ("online", "running"):
            return d
    return None


if __name__ == "__main__":
    main()
