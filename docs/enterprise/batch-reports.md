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

## Web

Insights › **Batch Reports**: a day picker, summary cards per kind of unit and
the day's utilities, then one table per unit (batch, start, end, cycle, step
times, values) with a PDF record per batch. *Daily report (PDF)* and *CSV*
download the same day.

## API

Anyone signed in; `403` without an Integrator or Enterprise licence.

| Route | What |
|---|---|
| `GET /api/v1/batch/units` | units and meters found in the tag list, with warnings for definitions that name missing tags |
| `GET /api/v1/batch/report?date=YYYY-MM-DD&tz=Asia/Jakarta` | JSON report of a day (default today); or `from`/`to` (Unix seconds, at most 31 days) |
| `GET /api/v1/batch/report.csv?…` | every batch of the range, one line each |
| `GET /api/v1/batch/report.pdf?…` | the daily report (summary, utilities, every unit's batches) |
| `GET /api/v1/batch/record.pdf?unit=CR-101&start=<unix>&tz=…` | the record of one batch: steps, values, a sign-off line |

Reports are computed on request from the historian, so they need the step tags
(and value tags) to be historised; nothing is stored.

## Not yet

* Scheduled e-mail of the daily batch report (the scheduled reports send tag
  statistics today).
* Electronic signature of a batch record (Part 11 signing covers exports).
