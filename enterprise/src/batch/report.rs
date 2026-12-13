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

use super::defs::{Agg, Daily, Defs, TagLoc, UnitDef};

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
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BatchRow {
    pub number: Option<f64>,
    pub start: i64,
    pub end: Option<i64>,
    pub duration_secs: i64,
    pub steps: Vec<StepTime>,
    pub values: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnitSummary {
    pub batches: usize,
    pub avg_cycle_secs: Option<f64>,
    pub avg_step_secs: Vec<StepTime>,
    pub values: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnitReport {
    pub unit: String,
    pub kind: String,
    pub batches: Vec<BatchRow>,
    pub running: Option<BatchRow>,
    pub summary: UnitSummary,
}

/// The day's total of a value over every unit of one kind (sum or average).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KindTotal {
    pub kind: String,
    pub batches: usize,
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
        });
    }
    Ok(BatchRow {
        number,
        start: w.start,
        end: w.end,
        duration_secs: end - w.start,
        steps: steps_out,
        values,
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
    let values = unit
        .values
        .iter()
        .enumerate()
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
        })
        .collect();
    UnitSummary {
        batches: n,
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
                }
            })
            .collect();
        let _ = rep;
        out.push(KindTotal {
            kind: def.kind.clone(),
            batches: same_kind.iter().map(|(_, r)| r.batches.len()).sum(),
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
    Ok(Report {
        from,
        to,
        computed_at: now,
        units,
        kinds,
        meters,
        warnings,
    })
}

/// CSV of every batch: unit, number, start, end, duration and each step and value.
pub fn csv(r: &Report, offset: i64) -> String {
    let mut out = String::from("unit,kind,batch,start,end,duration_min,steps,values\n");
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
                .map(|c| {
                    format!(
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
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            out.push_str(&format!(
                "{},{},{},{},{},{:.1},{},{}\n",
                q(&u.unit),
                q(&u.kind),
                b.number.map_or(String::new(), |n| format!("{n:.0}")),
                local(b.start, offset),
                b.end.map_or(String::new(), |e| local(e, offset)),
                b.duration_secs as f64 / 60.0,
                q(&steps),
                q(&values)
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
