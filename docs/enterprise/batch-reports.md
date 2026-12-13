# Batch reports (Integrator)

Per-batch records and a daily report of batch equipment (crystallisers,
reactors, filter presses, anything that runs a step program), computed from the
historian. They replace the usual chain of SQL bind lists, scripts and an Excel
template printed to PDF.

Licence: Integrator and Enterprise, like the other PDF reports. The industry
templates that declare the batch units are free in core.

## Where the batches come from

A unit is declared on its **step tag** in core (`source_config.batch`, see core
`docs/templates.md`): the unit name, step names by value, the step a batch
starts with, the batch number tag and the values to aggregate per batch.

* A batch starts when the step tag changes to `start_step`, and ends when the
  next batch starts or the step returns to 0 (idle).
* Step times: the time between two samples of the step tag counts for the
  step of the earlier one.
* Values: each value tag's samples inside the batch, reduced by `agg`
  (`first`, `last`, `min`, `max`, `avg`, `delta`). The batch number is the last
  value of the number tag inside the batch.
* The daily summary reduces every value over the day's batches with its
  `daily` rule (`sum`, `avg`, `min`, `max`), per unit and per kind of unit
  (all crystallisers together, all presses together).
* Meters marked `source_config.report: {daily: delta, label: ...}` show the
  day's consumption (last minus first sample; none when the meter went back).

* **Checks** (`checks` in the definition, core v0.72.0): for food-safety
  records such as CIP runs. A check names a step and conditions (a tag at or
  above `min`/`min_tag`, at or below `max`/`max_tag`; a `_tag` limit is the
  active program's value, as the PLC publishes it) and a hold time
  (`hold_min`, or `hold_tag` in minutes). The record counts the seconds every
  condition held at once during that step (sample and hold, cumulative;
  `continuous: true` counts the longest unbroken stretch) and passes when that
  reaches the hold time; it also shows the best value each condition reached.
  A required step that did not run fails; `required: <tag>` makes a step
  required only when that tag reads 1 in the batch (sanitise in some programs),
  `required: false` never. The batch's **result** is `pass` when every check
  passed or was skipped, `fail` otherwise. Summaries count passed and failed.
* **Names**: a value with `names` (a list by code) shows the name: the object a
  CIP circuit cleaned, the product of a batch. Named values have no daily
  figure.
* **Titles**: `title` names one record ("CIP run", "Divert"; default
  "Batch") and `report_title` the report of that kind ("Daily CIP summary",
  "Pasteuriser divert log").

A day is local midnight to midnight in the time zone asked for (whole-hour
offsets: `Asia/Jakarta`, `+07:00`, `UTC`). A day's report lists the batches
that **ended** that day; the batch still running is shown apart. The step
history is read from 24 hours before the day, so a batch that started the day
before is complete.

The dry fractionation template ships with nine units (CR-101…106, FP-201A/B/C)
and two daily meters (plant electricity, chilled water). Its daily report gives
batches per day, average cycle and step times, olein and stearin tonnes, average
olein yield and final temperature, batch energy, and the presses' cycles,
maximum feed and squeeze pressure and filtrate.

The physical refinery template declares its two leaf filters (F-401A/B) as
batch units, so their filtration cycles appear here too; its shift and daily
figures are in the [production reports](production-reports.md). Renaming a
tag rewrites the refs to it in the batch definitions (core v0.71.0).

The liquid-food template declares four units: the CIP circuits CIP-1 and
CIP-2 (`kind: cip`, checks on the caustic, acid and sanitise phases), the
pasteuriser's divert valve (`kind: divert`: each divert with its lowest
holding temperature, the legal limit and the volume diverted) and the mixing
tank MX-201 (`kind: mixing`). Its **CIP run record** PDF opens with the
result, lists each check (required limit, value reached, time held against
the time required, verdict), the object and program, step times, water,
chemicals, steam and recovery, and ends with sign-off lines for the operator
and QA and whether the equipment is released. `kind=cip` gives the **daily
CIP summary**, `kind=divert` the **pasteuriser divert log**.

## Web

Insights › **Batch Reports**: a day picker, a tab per kind of unit when there
are several (each with its own titled PDF), summary cards per kind (with
passed and failed counts when the units have checks) and the day's utilities,
then one table per unit (number, start, end, time, result, step times,
values) with a PDF record per batch. *Daily report (PDF)* and *CSV* download
the same day.

## API

Anyone signed in; `403` without an Integrator or Enterprise licence.

| Route | What |
|---|---|
| `GET /api/v1/batch/units` | units and meters found in the tag list, with warnings for definitions that name missing tags |
| `GET /api/v1/batch/report?date=YYYY-MM-DD&tz=Asia/Jakarta` | JSON report of a day (default today); or `from`/`to` (Unix seconds, at most 31 days); `kind=cip` keeps one kind of unit (no meters then) |
| `GET /api/v1/batch/report.csv?…` | every batch of the range, one line each, with its result and checks |
| `GET /api/v1/batch/report.pdf?…` | the daily report (summary, utilities, every unit's batches), titled by `report_title` when the units share one |
| `GET /api/v1/batch/record.pdf?unit=CR-101&start=<unix>&tz=…` | the record of one batch: result, checks, steps, values, sign-off lines |

Reports are computed on request from the historian, so they need the step tags
(and value tags) to be historised; nothing is stored.

## Not yet

* Scheduled e-mail of the daily batch report (the scheduled reports send tag
  statistics today).
* Electronic signature of a batch record (Part 11 signing covers exports).
