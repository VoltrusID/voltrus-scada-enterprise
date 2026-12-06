# Energy per work order

kWh, peak kW, cost, CO2 and kWh per good unit for every work order, from the
plant's own energy meters. Idle, paused and changeover energy are reported
next to the orders, not hidden in them. Licence: Integrator or Enterprise
(the same as the PLN bill; there is no separate `energy` flag). Code:
`enterprise/src/energy/orders/`, web client
`enterprise/client/src/panels/EnergyOrders*.tsx` (tab **Insights › Energy per
Order**). Design and tiering: core `docs/ems.md`.

## Model

* **Meter**: a cumulative kWh counter stored in the historian (device and tag),
  with multiplier (CT × PT × unit), optional rollover value and the longest
  step between samples that still counts as continuous (`max_gap_secs`,
  default 300). Independent of the PLN bill's meters.
* **Line**: where orders run. It has its meters (several are added up), the
  codes other systems use for it (MES line or station codes), a tariff, a
  split rule for meters it shares with other lines, the changeover limit
  (default 60 min), the demand interval for peak kW (default 15 min), a grid
  emission factor (kg CO2/kWh, optional) and the name of its unit of output.
* **Work order**: `{order number, product, line, running segments, good, reject}`.
  It is built from **events** (start, pause, resume, end, qty, set_qty), each
  stored once under a key, and folded again whenever one arrives, sorted by
  time. Late, repeated or out-of-order events give the same order. An order
  runs while at least one of its stations runs; its quantities are those of
  the station with the highest operation sequence (the last routing step on
  the line).
* **Tariff**: time-of-use bands, each with a price per kWh and the local hours
  it applies in (optionally per weekday, may cross midnight); one band has no
  hours (the base rate). Presets: PLN I-3 (LWBP base, WBP 18:00-22:00 at
  K × LWBP, 2025 rates), a peak/shoulder/off-peak example and a flat rate. Time
  zones are fixed offsets: no daylight saving, no holiday calendar yet.

## Allocation

The report range (widened to cover every order in it whole) is cut at every
order start, pause, resume and end, every tariff band edge and every demand
interval edge. In each slice, a meter's energy is the counter difference
`E(b) − E(a)` (linear between the samples around `a` and `b`) and goes to:

| Who | When |
| --- | --- |
| The running orders on the meter's lines | split by the line's rule (below) |
| The order's **paused** energy | the line is between two segments of one order |
| The next order's **changeover** energy | between two orders less than the changeover limit apart; credited to the next order, never added to its kWh |
| The line's **idle** energy | otherwise |

Split rules for a meter that feeds several lines or runs several orders at once:

* `runtime` (default): equal shares among the orders running at that moment.
  Over an order's life this is its runtime share. Nothing running: idle,
  split by the mapping weights.
* `quantity`: in proportion to each running order's production rate
  ((good + reject) ÷ its runtime); equal shares when no quantity is known.
* `fixed`: the meter is split between its lines by the mapping weights whether
  they run or not; a line that does not run gets its share as idle.

Lines that share a meter should use the same rule; the report warns otherwise
and uses the first line's. A report for one line still computes every line that
shares a meter with it, so the split does not depend on the filter.

Per order: kWh, kWh per good unit (none when good = 0, flag `no_good_units`),
peak kW (highest average over one clock-aligned demand interval, counting only
the time the order ran in it, at least 60 s), cost per tariff band, CO2
(kWh × the line's factor), paused and changeover kWh and cost, and the
comparison with the product's baseline: the configured kWh per unit, else the
lowest kWh per good unit of the product's clean (`ok`), finished orders in the
same report.

**Integrity.** Every report is computed from the raw historian samples when it
is asked for (nothing is cached), so a corrected order or late data changes it,
and the same inputs always give the same numbers. For every meter, orders +
paused + changeover + idle equal what it counted (the "meter check" in the
report). Gaps are not silently filled:

* `estimated`: samples stopped for longer than `max_gap_secs` while the order
  ran. The counter difference across the gap is kept (energy is conserved) and
  reported as `kwh_estimated` with `gap_secs`.
* `incomplete`: no samples at all on one side (before the meter's first or
  after its last sample), `missing_secs`; that energy is not counted. Also
  when the line has no meter.
* `meter_reset`: the counter went down without a rollover; the one step is lost.

Reports cover at most 31 days, and orders that run past the range are
included whole.

## Where orders come from

| Source | How |
| --- | --- |
| Voltrus MES | MES webhook bus, event `production.event` (one per shop-floor log row, MES PR #4), to `POST /api/v1/energy/orders/ingest/voltrus-mes`. In the MES: Setup › Webhooks, add the endpoint with that URL and the `production.event` type; paste the endpoint secret in **Setup › Where orders come from**. Signed with `X-Voltrus-Signature-V2` (HMAC-SHA256 of `"<t>.<body>"`, at most 5 min old); each event is stored once by its id. The line is found by `lineCode`, then `stationCode`. The MES production report CSV can also be imported as is. |
| PLC tags | Per line: order number tag (0 = none), running bit (> 0.5), optional cumulative good and reject counters, order number prefix, optional product number tag and names. Read from the live tag cache every 2 s, Good quality only. Number changes or goes to 0: the order ends; bit rises: start or resume; bit falls: pause. Counter increases go with each pause and end and every 5 minutes. State is saved, so a restart continues the order. |
| REST API | `POST /events` and `PUT /records` below, with an API key of the integration role. |
| Operator entry | **Line control** tab (operator role and up): start with an order number and product, pause, resume, end with quantities. |
| CSV | **Setup › CSV import**: `order_id,line,product,start,end,qty_good,qty_reject` (times RFC 3339 or Unix seconds; empty `end` = running), or the Voltrus MES production report. Records can be imported again with corrections. |

MQTT is not a direct source yet: route MQTT messages to the REST API with a flow
(MQTT trigger, HTTP request node) if needed.

## API

Under `/api/v1/energy/orders`. Every endpoint needs the licence (403 otherwise).
Writes are in the audit log (`energy_wo_*` actions).

| Method and path | Role | What |
| --- | --- | --- |
| `GET /setup` | signed in | lines, meters, tariffs, presets, baselines, MES connection state, demo state |
| `GET /report?from&to&line` | signed in | the report (JSON); `from`/`to` RFC 3339 or Unix seconds, default the last 7 days |
| `GET /report.csv`, `GET /report.pdf` | signed in | the same as CSV (UTF-8 with BOM) and PDF |
| `GET /items/{id}/events` | signed in | an order with its stored events |
| `POST /lines/{id}/hmi` | operator | `{action: start\|pause\|resume\|end, order_id?, product?, qty_good?, qty_reject?}` |
| `POST /events` | configuration | `{events: [{order_id, line, event, ts?, product?, station?, op_seq?, qty_good?, qty_reject?, event_id?}]}`, 1 to 1000; `line` is the line id, name or a code; `event_id` makes retries harmless |
| `PUT /records` | configuration | `{records: [{order_id, line, product?, start, end?, qty_good, qty_reject}]}`: whole orders; sending one again replaces it |
| `POST /import` | configuration | CSV body (`text/csv`) |
| `POST/PUT/DELETE /tariffs[/{id}]`, `/meters[/{id}]`, `/lines[/{id}]` | configuration | configuration |
| `PUT /baselines` | configuration | `{product, kwh_per_unit}` (`null` removes) |
| `PUT /mes` | configuration | `{secret}` (16-256 characters; `null` disconnects) |
| `DELETE /items/{id}` | configuration | delete an order and its events |
| `POST /demo` | configuration | `{on: true}` loads the demo, `{on: false}` stops extending it |
| `POST /ingest/voltrus-mes` | public, signed | the MES webhook |

Example: an order from a third-party MES.

```sh
curl -X POST https://scada.example/api/v1/energy/orders/events \
  -H "Authorization: Bearer $VOLTRUS_API_KEY" -H 'Content-Type: application/json' \
  -d '{"events":[
    {"order_id":"WO-1042","line":"L3","product":"Still water 600 ml","event":"start","ts":"2026-12-06T08:00:00+07:00","event_id":"mes-77810"},
    {"order_id":"WO-1042","line":"L3","event":"end","ts":"2026-12-06T11:40:00+07:00","qty_good":41200,"qty_reject":180,"event_id":"mes-77854"}]}'
```

## Demo

**Setup › Demo data › Load the demo bottling plant** (or `POST /demo`). It
creates an invented plant: "Line 3 PET bottling (demo)" (still water, sparkling
water, iced tea) and "Line 4 case packing (demo)", a meter on each and a
compressed-air meter shared by both, the PLN I-3 tariff and a 0.87 kg/kWh
example emission factor. It writes 8 days of one-minute counter samples (device
`demo-energy-meters`) and the orders of those days (two shifts, Sundays off,
changeovers of 20-45 minutes, some short stops), then extends both every
minute while it is on, so an order is always running in working hours. Each
week it has a 25-minute meter outage on line 3, during Wednesday's first
bottling order, and one case-packing batch rejected whole (no good units). Everything is a function of the time, so
loading it again writes nothing new. Stop it with **Stop the demo ticker**;
delete its lines, meters and tariff to remove it.

## Not in this version

Multi-site roll-up, scheduled per-order reports by email, ESG export formats,
demand charges, holiday calendars and daylight saving in tariffs, and MQTT as a
direct source.
