# Production reports (Integrator)

Shift and daily reports of a continuous line (a refinery, an extrusion line,
a mill), computed from the historian: feed and product, loss and yield,
chemicals and energy per tonne, quality and vacuum. They are the
continuous-process twin of the [batch reports](batch-reports.md), with the
same licence, day picker, CSV and PDF.

Licence: Integrator and Enterprise. The industry templates that declare the
lines are free in core.

## Where the figures come from

A line is declared on one of its tags in core (`source_config.production`,
see core `docs/templates.md`): the line name, its shifts (`HH:MM` starts), a
running tag, the values to compute and figures derived from them.

* **Periods:** every shift, and the production day, which starts with the
  first shift (shifts at 06:00, 14:00 and 22:00 make the day 06:00 to 06:00).
  A day's report asked for with no date is the production day running now:
  at 05:00 that is yesterday's.
* **History as sample-and-hold:** a sample stands until the next one, at most
  15 minutes (an outage does not count as production), and the last sample
  before a period stands at its start. Give the tags a history heartbeat
  (`history_max_interval_secs`, 60 in the refinery template).
* **Values** (`agg`): `integral` sums a rate per hour over time (t/h gives t,
  kW gives kWh, kg/h with `scale: 0.001` gives t); `avg` is time-weighted;
  `min`, `max`, `first`, `last`; `delta` for a meter (none when it went back);
  `time_above`/`time_below` count the minutes past `limit` (times `scale`:
  `scale: 0.016667` gives hours, for compressor run hours); `count_above`
  counts how many times the value rose above `limit` (diverts, compressor
  starts, ammonia alarms).
* **Derived figures**, per period from its values: `ratio` (a / b ×
  `scale`, for consumption per tonne and yield) and `pct_drop` (100 × (a − b)
  / a, for refining loss and FFA reduction).
* **Running:** minutes the running tag was 1.
* **Utility meters** marked `source_config.report: {daily: delta}` (the same
  as the batch reports) show the production day's consumption.

The physical refinery template ships with one line: crude oil fed, RBD oil
produced, fatty acid distillate, FFA in and out (average and highest),
minutes with FFA above 0.08 %, phosphoric acid, bleaching earth, citric acid,
steam, thermal oil heat and electricity, deodoriser vacuum (average, worst,
minutes above 4 mbar) and temperature; derived refining loss, RBD yield, FFA
reduction, and acid, earth, citric acid, steam, heat and electricity per
tonne.

The liquid-food template ships with two lines. **Process line**: raw milk
received, pasteurised to buffer, diverted to the balance tank, time diverted,
diverts, product filled, lowest holding tube temperature, warmest product out,
pasteuriser steam; divert share and steam per m³. **Ammonia refrigeration**
(its own daily report with `line=Ammonia refrigeration`): run hours and
starts per compressor, electricity, cooling delivered, average saturated
suction and condensing temperatures, highest discharge pressure, high-pressure
cutouts, average ice-water temperature, ammonia warnings (25 ppm), alarms
(150 ppm), ESD trips, minutes above 25 ppm and the highest reading; COP
(cooling delivered / electricity).

## Web

Insights › **Production Reports**: a production-day picker, cards with the
day's key figures, then per line a table with a column per shift and the day
(an asterisk marks a period still running), a PDF per shift for the
handover, a daily PDF of that line alone, and the day's utility meters.
*Daily report (PDF)* and *CSV* download the same day.

## API

Anyone signed in; `403` without an Integrator or Enterprise licence.

| Route | What |
|---|---|
| `GET /api/v1/production/lines` | lines found in the tag list, with warnings for definitions that name missing tags or values |
| `GET /api/v1/production/report?date=YYYY-MM-DD&tz=Asia/Jakarta` | JSON: every line's shifts and production day, meters (default: the day running now) |
| `GET /api/v1/production/report.csv?…` | one line per line, period and figure |
| `GET /api/v1/production/report.pdf?…` | the daily report: a column per shift and the day; `line=` for one line's own report (titled "<line> daily report") |
| `GET /api/v1/production/shift.pdf?line=Refinery%20line%201&shift=2&date=…&tz=…` | one shift next to the day so far, with handover sign-off lines |

Reports are computed on request from the historian; nothing is stored.

## Not yet

* Scheduled e-mail of the shift and daily reports.
* Lab results entered by hand (FFA, colour, peroxide value) as report values;
  today a report reads tags, so a lab value needs an internal tag.
