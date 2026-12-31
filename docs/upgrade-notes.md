# Upgrade notes (Enterprise)

Changes in behaviour of the Enterprise add-on that can need action when
upgrading. Core changes are in `core/docs/upgrade-notes.md`. Newest first.

## v0.84.0

Core v0.84.0 (from v0.80.0). Nothing has to be changed. Details of each point
are in `core/docs/upgrade-notes.md`, v0.80.1 to v0.84.0.

- **Two-step sign-in.** A user can turn on a code from an authenticator app for
  their own Voltrus password. Sign-in through your identity provider or LDAP
  does not ask for it: set a second step there. Update older native consoles
  before anyone turns it on.
- **Built-in HTTPS**, off until `tls:` is in the config. A multi-site hub reads
  a site over `https://` only when the site's certificate comes from a public
  authority: with a certificate the server made itself, or one of your own
  authority, the hub does not connect.
- **The server keeps its secret** in `auth-secret` beside the database when the
  config has no `auth_secret`. Hot-standby pairs need the same `auth_secret` in
  both configs.
- **The native console** has the look the web client got in v0.83.0.
- **Live values are painted before the trends beside them**, and Modbus, S7,
  EtherNet/IP, BACnet and Voltrus PLC devices are read every `interval_ms`,
  counted from the start of one read to the start of the next. Raise
  `interval_ms` for a device that cannot keep up.

## v0.83.0

Core v0.80.0 (from v0.79.0). The web client has a new look, that of
voltrus.id. No server, database or configuration change; screens, layouts and
saved settings are kept. What operators will notice is listed in
`core/docs/upgrade-notes.md` (v0.80.0): pages in the top bar and screens in
the second, alarms on a page of their own, repeats of an alarm in one row,
on/off tags shown as a state, redrawn gauges and widgets.

**Sites with their own colours or font: look at both themes after upgrading.**

- Your colours and font are kept. Colours you left empty now take the new
  Voltrus ones: dark `#19191c` background, `#232327` surface, `#f5f5f6` text,
  `#00e575` accent; light `#f4f4f5`, `#ffffff`, `#121214`, `#00733e`.
- Contrast is checked against these when you next save. A theme that sets only
  some of the colours and was just readable on the old ones can be refused
  then, with the colours and the ratio in the message. Until you save, it is
  applied as it is.
- The default font is Plus Jakarta Sans, served by Voltrus itself. A font you
  picked or uploaded stays.

## v0.82.0

Core v0.79.0 (from v0.78.0). No action needed. New in core: MCP answers fit
the size limit instead of being refused.

- MCP `read_history` sizes its answer to the caller's byte limit (400 KB, or
  `mcp.public.max_response_bytes` on the public endpoint). Too many points
  for that limit: it reads the series again with fewer points per tag, and the
  answer says `"downsampled": true`, `bucket_ms` and a `note` on how to see
  more detail. It refuses only when even 24 points per tag do not fit. On the
  public demo, 2 tags over 24 h with `agg: sampling` had been refused.
- On the public endpoint a list answer that is too long (live values, tags,
  alarms) keeps as many entries as fit and adds `cut_to_fit` (`field`,
  `shown`, `total`, a note that more are available) instead of being refused.

## v0.81.0

Core v0.78.0 (from v0.77.0). No action needed; a server without a
`history:` block gets the defaults. New in core:

- History answers (Trends, CSV export, MCP `read_history`) hold at most
  `history.max_points` points (default 200 000) across all their tags, each
  tag thinned evenly to its share; the answer says `points_per_tag`. A trend
  of every tag of a large project over a day at full detail had taken the
  public demo from 66 MB to 316 MB.
- At most `history.max_concurrent` (default 4) history queries build at once.
- `history.roles.<role>` adds `max_tags`, `max_window_hours`, `max_points`,
  `max_concurrent` for a role; a refused query gets a message the Trends page
  shows. The public demo (scenarios/wtp-hmi/deploy/config.yaml) limits the
  `viewer` role. See `core/docs/historian.md#query-limits`.
- The web client asks for about as many points as the chart is wide, and 180
  per tag for the live sparklines it loads at sign-in.

## v0.80.0

Core v0.77.0 (from v0.76.2). No action needed: every existing command and
option works as before. New in core:

- A command-line client for running servers: `voltrus login`, `status`,
  `tags list|get|read|watch|write`, `alarms ...`, `events`, `audit`, `history`
  (CSV/JSON, aggregates), `devices`, `users`, `screens`,
  `project pull|diff|apply` (infrastructure as code; `diff` exits 3 when the
  server differs), `api` and `completions`. Reference: `core/docs/cli.md`.
  The Enterprise commands (`--license-status`, `--ha-witness`,
  `import intouch-screens`, ...) are unchanged and still listed by
  `voltrus --help`.
- `voltrus discover --protocol` adds S7, EtherNet/IP, OPC UA, DNP3 and BACnet.
- `voltrus --version` prints the Enterprise version.
- `voltrus backup` copies the database 4 MB per step (it crawled at about
  80 KB/s), and `project diff` right after an apply no longer reports changes
  that are not there.

## v0.79.2

Core v0.76.2 (from v0.76.1). No action needed. The Linux binaries no longer
keep growing in memory. v0.78.3 to v0.79.1 were built with a newer zig whose
musl malloc never gives freed memory back: the public demo went from 30 MB
after a start to 140 MB after a day. v0.79.2 is built with zig 0.15.2 again
and stays at about 22 MB. Remove any `MALLOC_ARENA_MAX` you set for Voltrus:
the binaries are musl, so it never had an effect. Core also answers
`GET /api/v1/history` with less memory (same JSON). `deploy-demo.sh --release
vX.Y.Z` deploys a GitHub release's binary to the demo instead of a local build.

## v0.79.1

Core v0.76.1 (from v0.76.0). No action needed. `explain_stop` stays on the
line or area of the machine you ask about, reads other machines' stop codes
only from their own tags, and keeps its answers smaller. The demo config
allows 30 public MCP calls per minute per address.

## v0.79.0

Core v0.76.0 (from v0.75.3). No action needed: everything new is off until
configured. New in Core: `mcp.public`, anonymous read-only MCP access for a
public demo (read tools only, limits per client address, answer size cap);
`mcp.instructions`, plant notes for AI clients; and the read tool
`explain_stop` ("why did the filler stop?"). See
[Core's MCP page](https://github.com/VoltrusID/voltrus-scada/blob/v0.76.0/docs/mcp.md#public-read-only-endpoint).
The demo deployment config (`scenarios/wtp-hmi/deploy/config.yaml`) turns the
public endpoint on.

## v0.78.3

Core v0.75.3 (from v0.75.2). No action needed. The command-line database
tools work again: `voltrus db stats`, `voltrus db vacuum`, `voltrus egress
list|run` and project export/import stopped at once with "Cannot start a
runtime from within a runtime" in v0.78.2 and earlier. `voltrus db vacuum`
(server stopped) is how an existing database gives back the space that
retention frees and switches to incremental mode, see
[Core's retention page](https://github.com/VoltrusID/voltrus-scada/blob/v0.75.3/docs/retention.md).

## v0.78.2

Core v0.75.2 (from v0.75.1) and a fix for shared demo accounts in the
electronic signatures. The Core items are in
[Core's upgrade notes](https://github.com/VoltrusID/voltrus-scada/blob/v0.75.2/docs/upgrade-notes.md)
under v0.75.2; that page uses Core's version numbers. What to know:

* **A shared demo account (`shared_accounts`) can't sign.** Wrong passwords at
  `POST /api/v1/compliance/signatures` were counted for the account. After 10
  of them it was locked for 15 minutes and every session of it ended, so one
  visitor could sign out all the others again and again. The endpoint now
  refuses a shared account before any password check, and nothing is counted.
  Personal accounts work as before.
* **A shared demo account can't pair phones, and phones are limited to 10 per
  user** (the site keeps its limit of 50), so one account can no longer take
  every place.
* **`/metrics` needs an API key or an admin sign-in.** **Action:** a Prometheus
  scraper that signs in as another user needs an API key.
* **Viewers and operators no longer see device addresses, the server's host name
  and network interfaces, or the connection info page.** Admins, the demo role
  and API keys still do. **Action:** a script that reads them as a viewer needs
  an API key.
* **Opening alarms, trends, exports or statistics no longer stops recording**,
  and the alarm panel counts every open alarm (core #136).

## v0.78.1

Core v0.75.1 (from v0.75.0) and a fix to the multi-site hub. The Core items are in
[Core's upgrade notes](https://github.com/VoltrusID/voltrus-scada/blob/v0.75.1/docs/upgrade-notes.md)
under v0.75.1; that page uses Core's version numbers. Coming from v0.77.3 or
older, read v0.78.0 below too. What to know:

* **Multi-site hub: a site's tag without a reading was stored as 0.** A tag
  never read, or whose device was offline, showed 0 with good quality on the
  hub: in its history, trends, CSV files and reports. It could raise low-limit
  alarms and clear high ones. It now has no value, and history has a gap.
  **Action:** update the hub before its sites, because an older hub still stores
  these zeros. Zeros already stored look like measured ones, so they are left as
  they are: do not trust a 0 in a hub's history from a time when the site's
  device was off. The sites' own history is correct.
* **The hub keeps the quality a site sends**, notices within a minute that a site
  went silent (a cut network), and no longer drops the tags that did not change.
  **Action:** update sites older than v0.78.0 too. They do not tell the hub when
  the last of their devices that still answered goes off, so the hub keeps
  showing its last value as good.
* **An unread tag has the quality `bad_no_value`.** It had `bad_comm_failure`,
  which now always means that the device cannot be reached. The tag's status
  stays `offline`. **Action:** a script or page that looks for unread tags by
  `bad_comm_failure` must accept both.
* **Sites with driver isolation get offline events and communication alarms
  that were missing.** With `driver_isolation.protocols` set (off by default), a
  device that stopped answering stayed online with its last values. It now goes
  offline as it does without isolation. **Action:** check who is notified of
  these alarms.
* **A device that is off when the server starts is shown as offline at once**,
  in the native console and the web client. Before, the console said "0 offline"
  and the web client showed the last stored values as current for up to 30
  seconds. Such devices are also listed as offline in `/api/v1/live` (with
  `timestamp` 0), `/api/v1/health` and `voltrus_device_up`.
* **The Windows Setup no longer stops at "VCRUNTIME140.dll was not found"** on a
  PC where the Setup of v0.77.3 or older failed. It does not run the program it
  replaces any more, so an unattended install goes through and the old
  `voltrus.exe` need not be deleted first.
* **Unattended upgrades: close the console first and check Setup's exit code.**
  When Setup is started silently from another Windows session (SSH, a remote
  management tool) while someone has the console open, it cannot close it. It
  then ends with exit code 5, puts the old version back and starts the service
  again. This is not new in this version.
* **Quick Start leaves gauges room above the scanned value.** Existing gauges
  keep their range: change it in the Data Manager where it is too small.

## v0.78.0

Core v0.75.0 (from v0.74.3). The add-on itself has no change. Every item is in
[Core's upgrade notes](https://github.com/VoltrusID/voltrus-scada/blob/v0.75.0/docs/upgrade-notes.md)
under v0.75.0, v0.74.5 and v0.74.4; that page uses Core's version numbers. What
needs action:

* **CSV files from a tag's CSV button were not measurements. Action: discard
  them and export the period again after the upgrade.** In every version up to
  and including v0.77.3 that export (`GET /api/v1/export/csv`) held generated
  numbers, not the stored history. The stored history itself, its charts,
  `GET /api/v1/data/export`, the native console's CSV export and reports are not
  affected.
* **Voltrus PLC tags never raised their limit alarms.** A tag of a Voltrus PLC
  device showed 0.00 as a normal value. Existing tags are repaired at the first
  start. **Action:** check the alarm limits set on them, because they raise
  alarms from now on.
* **Writing to Voltrus PLC tags** from screens, flows and recipes works. **Action:**
  update the PLC's runtime first: older ESP32 firmware forces the variable and
  drops the decimals. Voltrus PLCs on Linux can now be read.
* **Quick Start connects the PLC.** Before, it said so but saved no device, and
  its tags stayed offline. **Action** where it was used: delete the empty screen
  and tags it left, then run it again.
* **Shift reports follow the time zone of the computer that shows them**, not
  UTC. **Action:** upgrade the native console together with the server.
* **IEC 104 stations** whose clock runs well behind the server's: sync the clock,
  or their changes can be taken as old ones.
* **The Windows installer works on a clean PC.** The programs needed Microsoft's
  Visual C++ runtime, which Windows does not include, and Setup ended with "this
  computer could not be set up as a station". **Action** if that happened: run
  the Setup of v0.78.1 or newer. (The v0.78.0 Setup could show the message
  "VCRUNTIME140.dll was not found" one more time and wait for a click.) The
  Windows zip never had this problem.

## v0.77.3

Core v0.74.3 plus fixes to the InTouch window conversion:

* **S7 values show on converted windows.** A converted window binds S7 tags
  by device name (`{PLC_MIX/lt101}`), but the web client and writes look tags
  up by device id, so every S7 value and S7-driven colour stayed blank. The
  project import now stores the device id in those refs (core). Windows
  converted with an earlier version keep the old refs: convert and import
  them again.
* **No restart after the tag import.** S7 and OPC UA devices created by the
  InTouch tag import start polling at once (core), and the generated screens
  show without reloading the page.
* **Windows converted before their tags** now get a clear message ("Import
  the InTouch tag database first…", HTTP 400) in the InTouch windows panel,
  instead of "Internal server error".
* Card sparklines on narrow tags (a 0–1 power factor) get a sensible axis, and
  a server started with `devices: []` no longer creates the PLTS demo screens
  (core).
* Developer test node only: `voltrus import intouch-screens` accepts the stub
  licence the server already used.

## v0.77.2

Nothing needs action. Core v0.74.2: the script engine moves to rquickjs
0.15, whose QuickJS fixes known use-after-free bugs (RUSTSEC-2026-0709).
Scripts behave as before: the same globals, tag API, limits and error
messages; a source with a NUL byte is still refused. The add-on itself has
no change.

## v0.77.1

Nothing needs action. Core v0.74.1: security updates to dependencies.
The embedded MQTT broker no longer includes MQTT over WebSockets (it was
never started; the broker listens on TCP only), which removes the library
behind RUSTSEC-2026-0694. crossbeam-epoch is updated to 0.9.21
(RUSTSEC-2026-0204). The add-on itself has no change.

## v0.77.0

Core v0.74.0: OPC UA client fixes, found testing against Prosys OPC UA
Simulation Server 2026.2.4 and other real servers. The details are in
`core/docs/upgrade-notes.md`. What can need action:

* **Values no longer freeze after an OPC UA server restart.** Before, they
  stayed at the last reading, still Good, until Voltrus restarted. Now the
  device goes Offline with BadCommFailure values, and a new session starts.
  Alarms on bad quality and the device offline events now fire for such an
  outage.
* **Nodes that hold no number** (strings, arrays, structures, refused nodes)
  show BadConfigError instead of no value.
* **GUID node ids** are sent in the standard byte order. Ids saved from an
  older Browse still work; add them again from Browse to store the standard
  form.

Also fixed: secure connections by IP address, URLs without the server's
path, clear errors when a server rejects the Voltrus certificate or a
password, large values, and Browse into folders and objects. The add-on
itself has no change.

## v0.76.1

Nothing needs action. Core v0.73.1: value labels in 3D screens no longer
overlap where equipment stands close. A label moves to the nearest free spot
with a leader line to its equipment, keeps clear of the panels over the view,
and labels with no room at the current zoom show on hover or click
(`core/docs/scene-3d.md`).

## v0.76.0

Nothing needs action. Core v0.73.0: **3D screens** (live 3D plant layouts
in the project format, with bindings, alarm pulses, faceplate popups on
click and 2D ↔ 3D links; `core/docs/scene-3d.md`), and a 3D plant in each of
the three industry templates. 3D screens are free core: the add-on adds no
3D features and needs no change.

## v0.75.0

Nothing needs action. Core v0.72.0 (third industry template: liquid-food plant
with CIP and ammonia refrigeration; batch checks; `log10`/`pow`/… in
expressions). New in the add-on:

* **Batch checks and results**: CIP run records pass or fail against
  temperature × time × concentration, with sign-off lines for operator and QA
  ([batch-reports.md](enterprise/batch-reports.md)); values by name; titled
  records and reports; `kind=` on `/api/v1/batch/report*` for the daily CIP
  summary and the divert log; CSV gains `result` and `checks` columns (after
  `duration_min`; a script reading columns by position needs a look).
* **Production reports**: `count_above`, `scale` on time aggregates, and
  `line=` on `/api/v1/production/report*` for one line's own daily report
  (the refrigeration daily report).

## v0.74.0

Nothing needs action. Core v0.71.0 (second industry template: edible-oil
physical refinery; recipes move the simulation; tag renames reach batch and
production definitions). New in the add-on: **production reports**
(Integrator, [production-reports.md](enterprise/production-reports.md)): shift
and daily figures of continuous lines computed from the historian,
`GET /api/v1/production/…`, web tab Insights › Production Reports.

## v0.73.0

Nothing needs action. Core v0.70.0 (industry templates, the first being an
edible-oil dry fractionation line). New in the add-on: **batch reports**
(Integrator, [batch-reports.md](enterprise/batch-reports.md)): per-batch
records and a daily report computed from the historian, `GET /api/v1/batch/…`,
web tab Insights › Batch Reports.

## v0.67.1

Nothing needs action. An automatic takeover raises an alarm on the new primary,
so it is noticed when nobody watches the hot standby banner:

* Source `ha:takeover`, severity **warning**, type `event`; the text is
  "Hot standby: node <id> took over as primary (<failover_reason>)". It shows in
  the alarm list and history, goes through the notification rules of
  `ha:takeover`, and an operator acknowledges it (which also resolves it).
* Raised after a **health switchover** and after a **crash failover** (the
  primary stopped answering). Not after a switchover an operator asked for
  (`POST /api/v1/ha/force-failover`): the operator knows, and the audit trail has it.
* Stored through the durable alarm path (one transaction, synced to disk)
  before clients and notification rules hear of it; it replicates to the
  standby and survives a restart.
* Why warning: control keeps running on the new primary and the alarm asks an
  operator to look at the old one. The witness alarm (`ha:witness`) stays
  critical because there control stops.

## v0.63.1

Health-based switchover of hot standby pairs (new in 0.62.0,
[hot-standby.md](enterprise/hot-standby.md#health-based-switchover)):

* **New installs:** on by default, as in 0.62.0.
* **Pairs upgraded from an older release:** stays off. The pair keeps
  liveness-only failover (the standby takes over only when the primary is
  silent) until you turn it on. To turn it on, add to `config.yaml` on both
  nodes and restart them one at a time, standby first:

  ```yaml
  ha:
    health:
      enabled: true
  ```

  Containers can set `VOLTRUS_HA_HEALTH=1` instead. Check
  `GET /api/v1/ha/status`: `health.enabled` is `true` on both nodes and each
  shows the other's score under `health.peer`.
* A pair upgraded to 0.62.0 or 0.63.0 already ran with it on; upgrading such a
  pair to 0.63.1 turns it off unless `ha.health.enabled: true` is set.
