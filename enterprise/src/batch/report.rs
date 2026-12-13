//! Batches found in the history of each unit's step tag, with their step
//! times and aggregated values, and the daily summary.
//!
//! A batch starts at the first sample where the step tag reads the unit's
//! `start_step` after reading anything else, and ends where the next batch
//! starts or where the step returns to 0 (idle). The time between two samples
//! counts for the step of the earlier one. Batches that end inside the range
//! are reported; the one still running at its end is reported apart.

use anyhow::Result;
use serde::Serialize;
use voltrus::storage::Storage;

use super::defs::{Agg, CheckDef, Daily, Defs, Required, TagLoc, UnitDef};

/// How far before the range the step history is read, to find the start of
/// batches that end inside it.
pub const LOOKBACK_SECS: i64 = 24 * 3600;
/// The longest range one report covers.
pub const MAX_RANGE_SECS: i64 = 31 * 86_400;

pub type Sample = (i64, f64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Window {
    pub start: i64,
    /// `None`: still running at the end of the history read.
    pub end: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepTime {
    pub name: String,
    pub secs: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cell {
    pub name: String,
    pub unit: String,
    pub value: Option<f64>,
    pub decimals: i64,
    /// The value's name, for a value with `names` (an object, a product).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One condition of a check as it went: the limit it had to meet and the
/// best value reached in the step (the highest for a minimum).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConditionResult {
    pub name: String,
    pub unit: String,
    pub decimals: i64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub reached: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckResult {
    pub name: String,
    pub step: String,
    /// The step ran in this batch.
    pub ran: bool,
    pub required: bool,
    pub step_secs: i64,
    /// Seconds every condition held (the longest stretch when `continuous`).
    pub held_secs: i64,
    pub need_secs: Option<f64>,
    /// `None`: not required and not run (skipped).
    pub pass: Option<bool>,
    pub conditions: Vec<ConditionResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BatchRow {
    pub number: Option<f64>,
    pub start: i64,
    pub end: Option<i64>,
    pub duration_secs: i64,
    pub steps: Vec<StepTime>,
    pub values: Vec<Cell>,
    pub checks: Vec<CheckResult>,
    /// `pass` or `fail` when the unit has checks (`None` while running).
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnitSummary {
    pub batches: usize,
    pub passed: usize,
    pub failed: usize,
    pub avg_cycle_secs: Option<f64>,
    pub avg_step_secs: Vec<StepTime>,
    pub values: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnitReport {
    pub unit: String,
    pub kind: String,
    pub title: String,
    pub report_title: Option<String>,
    pub batches: Vec<BatchRow>,
    pub running: Option<BatchRow>,
    pub summary: UnitSummary,
}

/// The day's total of a value over every unit of one kind (sum or average).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KindTotal {
    pub kind: String,
    pub batches: usize,
    pub passed: usize,
    pub failed: usize,
    pub values: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MeterRow {
    pub label: String,
    pub unit: String,
    pub reference: String,
    pub first: Option<f64>,
    pub last: Option<f64>,
    pub delta: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub from: i64,
    pub to: i64,
    pub computed_at: i64,
    /// The report's title: the units' `report_title` when they share one.
    pub title: String,
    pub units: Vec<UnitReport>,
    pub kinds: Vec<KindTotal>,
    pub meters: Vec<MeterRow>,
    pub warnings: Vec<String>,
}

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// The batches in a step tag's samples (sorted by time).
pub fn windows(samples: &[Sample], start_step: f64) -> Vec<Window> {
    let mut out: Vec<Window> = Vec::new();
    let mut prev: Option<f64> = None;
    for &(ts, v) in samples {
        let open = out.last().is_some_and(|w| w.end.is_none());
        if same(v, start_step) && prev.is_some_and(|p| !same(p, start_step)) {
            if let Some(w) = out.last_mut().filter(|w| w.end.is_none()) {
                w.end = Some(ts);
            }
            out.push(Window {
                start: ts,
                end: None,
            });
        } else if open
            && same(v, 0.0)
            && !same(start_step, 0.0)
            && let Some(w) = out.last_mut()
        {
            w.end = Some(ts);
        }
        prev = Some(v);
    }
    out
}

/// Seconds per step value inside `[w.start, end)`, in order of first use.
pub fn step_times(samples: &[Sample], start: i64, end: i64) -> Vec<(f64, i64)> {
    let mut out: Vec<(f64, i64)> = Vec::new();
    for (i, &(ts, v)) in samples.iter().enumerate() {
        let next = samples.get(i + 1).map_or(end, |s| s.0);
        let a = ts.max(start);
        let b = next.min(end);
        if b <= a {
            continue;
        }
        match out.iter_mut().find(|(s, _)| same(*s, v)) {
            Some((_, secs)) => *secs += b - a,
            None => out.push((v, b - a)),
        }
    }
    out
}

/// The held value of `samples` at `t` (the last sample at or before it).
pub fn held_at(samples: &[Sample], t: i64) -> Option<f64> {
    let i = samples.partition_point(|s| s.0 <= t);
    (i > 0).then(|| samples[i - 1].1).filter(|v| v.is_finite())
}

/// The intervals `[a, b)` inside `[start, end)` where the step tag reads `step`.
pub fn step_intervals(steps: &[Sample], step: f64, start: i64, end: i64) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (i, &(ts, v)) in steps.iter().enumerate() {
        let next = steps.get(i + 1).map_or(end, |s| s.0);
        let (a, b) = (ts.max(start), next.min(end));
        if b <= a || !same(v, step) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.1 == a => last.1 = b,
            _ => out.push((a, b)),
        }
    }
    out
}

/// Samples of the tags a check reads, by role.
pub struct CheckSamples<'a> {
    pub hold: Option<&'a [Sample]>,
    pub required: Option<&'a [Sample]>,
    /// Per condition: the value, its minimum and maximum limit tags.
    pub conditions: Vec<(
        Option<&'a [Sample]>,
        Option<&'a [Sample]>,
        Option<&'a [Sample]>,
    )>,
}

/// One check over a batch `[start, end)`: how long every condition held in
/// the check's step (sample and hold: a value counts until the next sample),
/// against the hold time.
pub fn evaluate_check(
    def: &CheckDef,
    step_name: String,
    steps: &[Sample],
    data: &CheckSamples,
    start: i64,
    end: i64,
) -> CheckResult {
    let spans = step_intervals(steps, def.step, start, end);
    let step_secs: i64 = spans.iter().map(|(a, b)| b - a).sum();
    let last_in = |s: &[Sample]| -> Option<f64> {
        spans.iter().rev().find_map(|&(a, b)| {
            s.iter()
                .rev()
                .find(|x| x.0 < b && x.0 >= a)
                .map(|x| x.1)
                .or_else(|| held_at(s, a))
        })
    };
    let required = match &def.required {
        Required::Always => true,
        Required::Never => false,
        Required::When(_) => data
            .required
            .and_then(|s| {
                let i = s.partition_point(|x| x.0 < start);
                let lo = i.saturating_sub(1);
                s[lo..]
                    .iter()
                    .filter(|x| x.0 < end)
                    .map(|x| x.1)
                    .reduce(f64::max)
            })
            .is_some_and(|v| v >= 0.5),
    };
    // Limits as they stood during the step (a tag limit: its last value).
    let limits: Vec<(Option<f64>, Option<f64>)> = def
        .conditions
        .iter()
        .zip(&data.conditions)
        .map(|(c, (_, lo, hi))| {
            (
                c.min.or_else(|| lo.and_then(last_in)),
                c.max.or_else(|| hi.and_then(last_in)),
            )
        })
        .collect();
    let mut held = 0i64;
    let mut best = 0i64;
    let mut run = 0i64;
    let mut reached: Vec<Option<f64>> = vec![None; def.conditions.len()];
    for &(a, b) in &spans {
        // Breakpoints: every sample time of every tag the check reads.
        let mut cuts = vec![a, b];
        for (v, lo, hi) in &data.conditions {
            for s in [v, lo, hi].into_iter().flatten() {
                cuts.extend(s.iter().map(|x| x.0).filter(|&t| t > a && t < b));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for w in cuts.windows(2) {
            let (t0, t1) = (w[0], w[1]);
            let mut all = true;
            for (i, (c, (v, lo, hi))) in def.conditions.iter().zip(&data.conditions).enumerate() {
                let x = v.and_then(|s| held_at(s, t0));
                let min = c.min.or_else(|| lo.and_then(|s| held_at(s, t0)));
                let max = c.max.or_else(|| hi.and_then(|s| held_at(s, t0)));
                if let Some(x) = x {
                    let better = |r: f64| {
                        if min.is_some() || max.is_none() {
                            x > r
                        } else {
                            x < r
                        }
                    };
                    if reached[i].is_none_or(better) {
                        reached[i] = Some(x);
                    }
                }
                let ok =
                    x.is_some_and(|x| min.is_none_or(|m| x >= m) && max.is_none_or(|m| x <= m));
                all &= ok;
            }
            if all {
                held += t1 - t0;
                run += t1 - t0;
                best = best.max(run);
            } else {
                run = 0;
            }
        }
        run = 0;
    }
    let held_secs = if def.continuous { best } else { held };
    let need_secs = data
        .hold
        .and_then(last_in)
        .map(|m| m * 60.0)
        .or(def.hold_secs);
    let ran = step_secs > 0;
    let pass = if !ran {
        required.then_some(false)
    } else {
        Some(match need_secs {
            Some(n) => held_secs as f64 >= n,
            None => held_secs >= step_secs,
        })
    };
    CheckResult {
        name: def.name.clone(),
        step: step_name,
        ran,
        required,
        step_secs,
        held_secs,
        need_secs,
        pass,
        conditions: def
            .conditions
            .iter()
            .zip(limits)
            .zip(reached)
            .map(|((c, (min, max)), reached)| ConditionResult {
                name: c.name.clone(),
                unit: c.unit.clone(),
                decimals: c.decimals,
                min,
                max,
                reached,
            })
            .collect(),
    }
}

/// `pass` when every check passed or was skipped, `fail` otherwise.
pub fn overall(checks: &[CheckResult]) -> Option<String> {
    if checks.is_empty() {
        return None;
    }
    Some(
        if checks.iter().any(|c| c.pass == Some(false)) {
            "fail"
        } else {
            "pass"
        }
        .into(),
    )
}

/// The name of `value` in `names` (a whole number in range), if any.
pub fn name_of(names: &[String], value: Option<f64>) -> Option<String> {
    let v = value?;
    let i = v.round();
    if names.is_empty() || (v - i).abs() > 1e-6 || i < 0.0 {
        return None;
    }
    names.get(i as usize).cloned()
}

/// `agg` of the samples (sorted by time).
pub fn aggregate(samples: &[Sample], agg: Agg) -> Option<f64> {
    let vals = samples.iter().map(|s| s.1).filter(|v| v.is_finite());
    match agg {
        Agg::First => vals.clone().next(),
        Agg::Last => vals.clone().next_back(),
        Agg::Min => vals.clone().reduce(f64::min),
        Agg::Max => vals.clone().reduce(f64::max),
        Agg::Avg => {
            let v: Vec<f64> = vals.collect();
            (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
        }
        Agg::Delta => {
            let first = vals.clone().next()?;
            let last = vals.clone().next_back()?;
            Some(last - first)
        }
    }
}

/// `daily` of per-batch values (those that have one).
pub fn reduce(values: &[Option<f64>], daily: Daily) -> Option<f64> {
    let v: Vec<f64> = values.iter().flatten().copied().collect();
    if v.is_empty() {
        return None;
    }
    Some(match daily {
        Daily::Sum => v.iter().sum(),
        Daily::Avg => v.iter().sum::<f64>() / v.len() as f64,
        Daily::Min => v.iter().copied().fold(f64::INFINITY, f64::min),
        Daily::Max => v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    })
}

/// Samples of one tag, an hour at a time (the historian thins long reads).
pub async fn read(storage: &Storage, tag: &TagLoc, from: i64, to: i64) -> Result<Vec<Sample>> {
    let mut out = Vec::new();
    let mut s = from;
    while s <= to {
        let e = (s + 3599).min(to);
        for d in storage
            .query_history(&tag.device, &tag.metric, s, e)
            .await?
        {
            if out.last().is_none_or(|l: &Sample| d.timestamp > l.0) {
                out.push((d.timestamp, d.value));
            }
        }
        s = e + 1;
    }
    Ok(out)
}

fn within(samples: &[Sample], from: i64, to: i64) -> Vec<Sample> {
    samples
        .iter()
        .copied()
        .filter(|s| s.0 >= from && s.0 < to)
        .collect()
}

/// One batch's row: step times and values over `[start, end)` (the running
/// batch up to `now`).
pub async fn batch_row(
    storage: &Storage,
    unit: &UnitDef,
    steps: &[Sample],
    w: Window,
    now: i64,
) -> Result<BatchRow> {
    let end = w.end.unwrap_or(now).max(w.start);
    let mut times = step_times(steps, w.start, end);
    times.sort_by(|a, b| a.0.total_cmp(&b.0));
    let steps_out = times
        .into_iter()
        .map(|(v, secs)| StepTime {
            name: unit.step_name(v),
            secs,
        })
        .collect();
    let number = match &unit.number {
        Some(tag) => aggregate(&read(storage, tag, w.start, end - 1).await?, Agg::Last),
        None => None,
    };
    let mut values = Vec::new();
    for v in &unit.values {
        let value = match &v.tag {
            Some(tag) => {
                let s = read(storage, tag, w.start, end).await?;
                aggregate(&within(&s, w.start, end), v.agg)
            }
            None => None,
        };
        values.push(Cell {
            name: v.name.clone(),
            unit: v.unit.clone(),
            value,
            decimals: v.tag.as_ref().map_or(1, |t| t.decimals),
            text: name_of(&v.names, value),
        });
    }
    let mut checks = Vec::new();
    for c in &unit.checks {
        // From an hour before the batch, so a held value counts from its start.
        let from = w.start - 3600;
        let rd = |t: Option<&TagLoc>| {
            let t = t.cloned();
            async move {
                match t {
                    Some(t) => read(storage, &t, from, end).await.map(Some),
                    None => Ok(None),
                }
            }
        };
        let hold = rd(c.hold_tag.as_ref()).await?;
        let req = match &c.required {
            Required::When(t) => rd(Some(t)).await?,
            _ => None,
        };
        let mut conds = Vec::new();
        for k in &c.conditions {
            conds.push((
                rd(k.tag.as_ref()).await?,
                rd(k.min_tag.as_ref()).await?,
                rd(k.max_tag.as_ref()).await?,
            ));
        }
        let data = CheckSamples {
            hold: hold.as_deref(),
            required: req.as_deref(),
            conditions: conds
                .iter()
                .map(|(a, b, c)| (a.as_deref(), b.as_deref(), c.as_deref()))
                .collect(),
        };
        checks.push(evaluate_check(
            c,
            unit.step_name(c.step),
            steps,
            &data,
            w.start,
            end,
        ));
    }
    let result = if w.end.is_some() {
        overall(&checks)
    } else {
        None
    };
    Ok(BatchRow {
        number,
        start: w.start,
        end: w.end,
        duration_secs: end - w.start,
        steps: steps_out,
        values,
        checks,
        result,
    })
}

fn summary(unit: &UnitDef, batches: &[BatchRow]) -> UnitSummary {
    let n = batches.len();
    let avg_cycle_secs =
        (n > 0).then(|| batches.iter().map(|b| b.duration_secs as f64).sum::<f64>() / n as f64);
    let mut names: Vec<String> = Vec::new();
    for b in batches {
        for s in &b.steps {
            if !names.contains(&s.name) {
                names.push(s.name.clone());
            }
        }
    }
    let avg_step_secs = names
        .into_iter()
        .map(|name| {
            let total: i64 = batches
                .iter()
                .flat_map(|b| b.steps.iter().filter(|s| s.name == name))
                .map(|s| s.secs)
                .sum();
            StepTime {
                secs: if n > 0 { total / n as i64 } else { 0 },
                name,
            }
        })
        .collect();
    // Named values (an object, a product) have no meaningful daily figure.
    let values = unit
        .values
        .iter()
        .enumerate()
        .filter(|(_, v)| v.names.is_empty())
        .map(|(i, v)| Cell {
            name: v.name.clone(),
            unit: v.unit.clone(),
            value: reduce(
                &batches
                    .iter()
                    .map(|b| b.values.get(i).and_then(|c| c.value))
                    .collect::<Vec<_>>(),
                v.daily,
            ),
            decimals: v.tag.as_ref().map_or(1, |t| t.decimals),
            text: None,
        })
        .collect();
    UnitSummary {
        batches: n,
        passed: batches
            .iter()
            .filter(|b| b.result.as_deref() == Some("pass"))
            .count(),
        failed: batches
            .iter()
            .filter(|b| b.result.as_deref() == Some("fail"))
            .count(),
        avg_cycle_secs,
        avg_step_secs,
        values,
    }
}

/// Totals per kind of unit: each value reduced with its `daily` rule over
/// every batch of every unit of that kind.
fn kinds(defs: &Defs, units: &[UnitReport]) -> Vec<KindTotal> {
    let mut out: Vec<KindTotal> = Vec::new();
    for (def, rep) in defs.units.iter().zip(units) {
        if out.iter().any(|k| k.kind == def.kind) {
            continue;
        }
        let same_kind: Vec<(&super::defs::UnitDef, &UnitReport)> = defs
            .units
            .iter()
            .zip(units)
            .filter(|(d, _)| d.kind == def.kind)
            .collect();
        let values = def
            .values
            .iter()
            .filter(|v| v.names.is_empty())
            .map(|v| {
                let all: Vec<Option<f64>> = same_kind
                    .iter()
                    .flat_map(|(d, r)| {
                        let i = d.values.iter().position(|x| x.name == v.name);
                        r.batches
                            .iter()
                            .map(move |b| i.and_then(|i| b.values.get(i)).and_then(|c| c.value))
                    })
                    .collect();
                Cell {
                    name: v.name.clone(),
                    unit: v.unit.clone(),
                    value: reduce(&all, v.daily),
                    decimals: v.tag.as_ref().map_or(1, |t| t.decimals),
                    text: None,
                }
            })
            .collect();
        let _ = rep;
        out.push(KindTotal {
            kind: def.kind.clone(),
            batches: same_kind.iter().map(|(_, r)| r.batches.len()).sum(),
            passed: same_kind.iter().map(|(_, r)| r.summary.passed).sum(),
            failed: same_kind.iter().map(|(_, r)| r.summary.failed).sum(),
            values,
        });
    }
    out
}

/// The report of `[from, to)`: every unit's batches that ended in it, the one
/// running at `to` (when `to` is now or later), totals per kind and meters.
pub async fn compute(
    storage: &Storage,
    defs: &Defs,
    from: i64,
    to: i64,
    now: i64,
) -> Result<Report> {
    let mut units = Vec::new();
    for unit in &defs.units {
        let read_to = to.min(now);
        let steps = read(storage, &unit.step, from - LOOKBACK_SECS, read_to).await?;
        let mut batches = Vec::new();
        let mut running = None;
        for w in windows(&steps, unit.start_step) {
            match w.end {
                Some(end) if end > from && end <= to => {
                    batches.push(batch_row(storage, unit, &steps, w, now).await?)
                }
                None if to >= now => {
                    running = Some(batch_row(storage, unit, &steps, w, now).await?)
                }
                _ => {}
            }
        }
        let summary = summary(unit, &batches);
        units.push(UnitReport {
            unit: unit.unit.clone(),
            kind: unit.kind.clone(),
            title: unit.title.clone(),
            report_title: unit.report_title.clone(),
            batches,
            running,
            summary,
        });
    }
    let kinds = kinds(defs, &units);
    let mut meters = Vec::new();
    for m in &defs.meters {
        let s = read(storage, &m.tag, from, to.min(now)).await?;
        let first = aggregate(&s, Agg::First);
        let last = aggregate(&s, Agg::Last);
        meters.push(MeterRow {
            label: m.label.clone(),
            unit: m.unit.clone(),
            reference: m.tag.reference.clone(),
            first,
            last,
            delta: match (first, last) {
                // A meter that went back (replaced, reset) has no honest delta.
                (Some(a), Some(b)) if b >= a => Some(b - a),
                _ => None,
            },
        });
    }
    let mut warnings = defs.warnings.clone();
    if defs.units.is_empty() {
        warnings.push(
            "No batch units: mark a step tag with source_config.batch (see docs/templates.md in core)."
                .into(),
        );
    }
    let first = defs.units.first().and_then(|u| u.report_title.clone());
    let title = match first {
        Some(t)
            if defs
                .units
                .iter()
                .all(|u| u.report_title.as_deref() == Some(&t)) =>
        {
            t
        }
        _ => "Batch report".into(),
    };
    Ok(Report {
        from,
        to,
        computed_at: now,
        title,
        units,
        kinds,
        meters,
        warnings,
    })
}

/// CSV of every batch: unit, number, start, end, duration and each step and value.
pub fn csv(r: &Report, offset: i64) -> String {
    let mut out =
        String::from("unit,kind,batch,start,end,duration_min,result,steps,values,checks\n");
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    for u in &r.units {
        for b in &u.batches {
            let steps = b
                .steps
                .iter()
                .map(|s| format!("{}={:.1}", s.name, s.secs as f64 / 60.0))
                .collect::<Vec<_>>()
                .join("; ");
            let values = b
                .values
                .iter()
                .map(|c| match &c.text {
                    Some(t) => format!("{}={t}", c.name),
                    None => format!(
                        "{}={}{}",
                        c.name,
                        c.value.map_or("-".into(), |v| format!(
                            "{v:.*}",
                            c.decimals.clamp(0, 6) as usize
                        )),
                        if c.unit.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", c.unit)
                        }
                    ),
                })
                .collect::<Vec<_>>()
                .join("; ");
            let checks = b
                .checks
                .iter()
                .map(|c| {
                    format!(
                        "{}={} {:.1}/{} min",
                        c.name,
                        match c.pass {
                            Some(true) => "pass",
                            Some(false) => "fail",
                            None => "skipped",
                        },
                        c.held_secs as f64 / 60.0,
                        c.need_secs
                            .map_or("-".into(), |n| format!("{:.1}", n / 60.0))
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            out.push_str(&format!(
                "{},{},{},{},{},{:.1},{},{},{},{}\n",
                q(&u.unit),
                q(&u.kind),
                b.number.map_or(String::new(), |n| format!("{n:.0}")),
                local(b.start, offset),
                b.end.map_or(String::new(), |e| local(e, offset)),
                b.duration_secs as f64 / 60.0,
                b.result.as_deref().unwrap_or(""),
                q(&steps),
                q(&values),
                q(&checks)
            ));
        }
    }
    out
}

/// `YYYY-MM-DD HH:MM:SS` at a fixed offset.
pub fn local(ts: i64, offset: i64) -> String {
    match time::OffsetDateTime::from_unix_timestamp(ts + offset) {
        Ok(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.year(),
            t.month() as u8,
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        ),
        Err(_) => "-".into(),
    }
}
