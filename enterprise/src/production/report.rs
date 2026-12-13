//! Shift and day figures of each production line, computed from the history.
//!
//! The history is read as sample-and-hold: a sample stands until the next one
//! (at most [`MAX_HOLD_SECS`], so an outage does not count as production), and
//! the last sample before a period stands at its start. Averages are
//! time-weighted, integrals sum `rate × hours`, minutes past a limit add up the
//! time the held value was past it.

use std::collections::HashMap;

use anyhow::Result;
use serde::Serialize;
use voltrus::storage::Storage;

use super::defs::{Agg, Defs, DerivedDef, LineDef, Op, ValueDef};
use crate::batch::defs::TagLoc;
pub use crate::batch::report::local;
use crate::batch::report::{Cell, MeterRow, Sample, read};

/// How long a sample stands without a newer one.
pub const MAX_HOLD_SECS: i64 = 900;
/// How far before a period the history is read, for the value at its start.
pub const LOOKBACK_SECS: i64 = MAX_HOLD_SECS;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PeriodReport {
    pub name: String,
    pub from: i64,
    pub to: i64,
    /// The period is not over yet (values up to now).
    pub partial: bool,
    /// Minutes the line was running (the running tag at 1), when it has one.
    pub running_min: Option<f64>,
    /// Minutes with history in the period (of the line's first value tag).
    pub covered_min: f64,
    pub values: Vec<Cell>,
    pub derived: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LineReport {
    pub line: String,
    pub kind: String,
    pub shifts: Vec<PeriodReport>,
    pub day: PeriodReport,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub from: i64,
    pub to: i64,
    pub computed_at: i64,
    pub lines: Vec<LineReport>,
    pub meters: Vec<MeterRow>,
    pub warnings: Vec<String>,
}

/// Held segments `(from, to, value)` of `samples` inside `[from, to)`.
pub fn segments(samples: &[Sample], from: i64, to: i64) -> Vec<(i64, i64, f64)> {
    let mut out = Vec::new();
    for (i, &(ts, v)) in samples.iter().enumerate() {
        if !v.is_finite() {
            continue;
        }
        let next = samples.get(i + 1).map_or(to, |s| s.0);
        let end = next.min(ts + MAX_HOLD_SECS);
        let a = ts.max(from);
        let b = end.min(to);
        if b > a {
            out.push((a, b, v));
        }
    }
    out
}

/// The value at `t`: the last sample at or before it, if it still stands.
pub fn value_at(samples: &[Sample], t: i64) -> Option<f64> {
    samples
        .iter()
        .rev()
        .find(|s| s.0 <= t && s.1.is_finite())
        .filter(|s| t - s.0 <= MAX_HOLD_SECS)
        .map(|s| s.1)
}

/// `agg` of the samples over `[from, to)`; `limit` for the time aggregates.
pub fn compute(
    samples: &[Sample],
    from: i64,
    to: i64,
    agg: Agg,
    limit: Option<f64>,
) -> Option<f64> {
    let seg = segments(samples, from, to);
    let secs: i64 = seg.iter().map(|s| s.1 - s.0).sum();
    let inside = || {
        samples
            .iter()
            .filter(|s| s.0 >= from && s.0 < to && s.1.is_finite())
            .map(|s| s.1)
    };
    match agg {
        Agg::First => value_at(samples, from).or_else(|| inside().next()),
        Agg::Last => value_at(samples, to - 1),
        Agg::Min => seg.iter().map(|s| s.2).reduce(f64::min),
        Agg::Max => seg.iter().map(|s| s.2).reduce(f64::max),
        Agg::Avg => (secs > 0)
            .then(|| seg.iter().map(|s| s.2 * (s.1 - s.0) as f64).sum::<f64>() / secs as f64),
        Agg::Delta => {
            let a = compute(samples, from, to, Agg::First, None)?;
            let b = compute(samples, from, to, Agg::Last, None)?;
            (b >= a).then_some(b - a)
        }
        Agg::Integral => {
            (secs > 0).then(|| seg.iter().map(|s| s.2 * (s.1 - s.0) as f64).sum::<f64>() / 3600.0)
        }
        Agg::TimeAbove | Agg::TimeBelow => {
            let limit = limit?;
            (secs > 0).then(|| {
                seg.iter()
                    .filter(|s| {
                        if agg == Agg::TimeAbove {
                            s.2 > limit
                        } else {
                            s.2 < limit
                        }
                    })
                    .map(|s| (s.1 - s.0) as f64)
                    .sum::<f64>()
                    / 60.0
            })
        }
        Agg::CountAbove => {
            let limit = limit?;
            // A rise counts where a held segment above the limit follows one
            // at or below it; a period that starts above counts if it rose
            // from below at its very start.
            let before = value_at(samples, from - 1);
            let mut prev_above = before.map(|v| v > limit);
            let mut n = 0.0;
            for s in &seg {
                let above = s.2 > limit;
                if above && prev_above == Some(false) {
                    n += 1.0;
                }
                prev_above = Some(above);
            }
            (secs > 0).then_some(n)
        }
    }
}

/// A derived figure from the period's values (by id).
pub fn derive(d: &DerivedDef, values: &HashMap<&str, Option<f64>>) -> Option<f64> {
    let a = (*values.get(d.a.as_str())?)?;
    let b = (*values.get(d.b.as_str())?)?;
    let v = match d.op {
        Op::Ratio => {
            if b == 0.0 {
                return None;
            }
            a / b * d.scale
        }
        Op::PctDrop => {
            if a == 0.0 {
                return None;
            }
            100.0 * (a - b) / a
        }
    };
    v.is_finite().then_some(v)
}

/// The periods of a production day: every shift, then the whole day.
/// `day_start` is the Unix time the day's first shift starts.
pub fn periods(line: &LineDef, day_start: i64) -> Vec<(String, i64, i64)> {
    let first = line.day_start_min();
    let mut out: Vec<(String, i64, i64)> = line
        .shifts
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let from = day_start + (s.start_min - first) * 60;
            let to = line.shifts.get(i + 1).map_or(day_start + 86_400, |n| {
                day_start + (n.start_min - first) * 60
            });
            (s.name.clone(), from, to)
        })
        .collect();
    out.push(("Day".into(), day_start, day_start + 86_400));
    out
}

type Cache = HashMap<String, Vec<Sample>>;

async fn samples<'a>(
    storage: &Storage,
    cache: &'a mut Cache,
    tag: &TagLoc,
    from: i64,
    to: i64,
) -> Result<&'a Vec<Sample>> {
    if !cache.contains_key(&tag.reference) {
        let s = read(storage, tag, from - LOOKBACK_SECS, to).await?;
        cache.insert(tag.reference.clone(), s);
    }
    Ok(&cache[&tag.reference])
}

fn cell(v: &ValueDef, value: Option<f64>) -> Cell {
    Cell {
        name: v.name.clone(),
        unit: v.unit.clone(),
        // `+ 0.0` turns the -0.0 of an empty sum into 0.
        value: value.map(|x| {
            0.0 + {
                x * if matches!(
                    v.agg,
                    Agg::Integral | Agg::Delta | Agg::TimeAbove | Agg::TimeBelow
                ) {
                    v.scale
                } else {
                    1.0
                }
            }
        }),
        decimals: v.decimals,
        text: None,
    }
}

/// One period of one line, with history cached across periods.
async fn period(
    storage: &Storage,
    cache: &mut Cache,
    line: &LineDef,
    (name, from, to): (String, i64, i64),
    now: i64,
    read_from: i64,
    read_to: i64,
) -> Result<PeriodReport> {
    let end = to.min(now).max(from);
    let mut values = Vec::new();
    let mut by_id: HashMap<&str, Option<f64>> = HashMap::new();
    let mut covered = 0.0;
    for (i, v) in line.values.iter().enumerate() {
        let x = match &v.tag {
            Some(tag) if end > from => {
                let s = samples(storage, cache, tag, read_from, read_to).await?;
                if i == 0 {
                    covered = segments(s, from, end)
                        .iter()
                        .map(|g| (g.1 - g.0) as f64)
                        .sum::<f64>()
                        / 60.0;
                }
                compute(s, from, end, v.agg, v.limit)
            }
            _ => None,
        };
        let c = cell(v, x);
        by_id.insert(v.id.as_str(), c.value);
        values.push(c);
    }
    let derived = line
        .derived
        .iter()
        .map(|d| Cell {
            name: d.name.clone(),
            unit: d.unit.clone(),
            value: derive(d, &by_id),
            decimals: d.decimals,
            text: None,
        })
        .collect();
    let running_min = match &line.running {
        Some(tag) if end > from => {
            let s = samples(storage, cache, tag, read_from, read_to).await?;
            compute(s, from, end, Agg::TimeAbove, Some(0.5))
        }
        _ => None,
    };
    Ok(PeriodReport {
        name,
        from,
        to,
        partial: to > now,
        running_min,
        covered_min: covered,
        values,
        derived,
    })
}

/// One line's shifts and day, `day_start` being the start of its first shift.
pub async fn line_report(
    storage: &Storage,
    line: &LineDef,
    day_start: i64,
    now: i64,
) -> Result<LineReport> {
    let mut cache = Cache::new();
    let read_to = (day_start + 86_400).min(now);
    let mut shifts = Vec::new();
    for p in periods(line, day_start) {
        shifts.push(period(storage, &mut cache, line, p, now, day_start, read_to).await?);
    }
    // periods() ends with the whole day.
    let day = shifts.pop().expect("periods end with the day");
    Ok(LineReport {
        line: line.line.clone(),
        kind: line.kind.clone(),
        shifts,
        day,
    })
}

/// Every line's production day starting at local midnight `midnight` (its
/// first shift's start added), and the day's utility meters.
pub async fn compute_day(
    storage: &Storage,
    defs: &Defs,
    meters: &[crate::batch::defs::MeterDef],
    midnight: i64,
    now: i64,
) -> Result<Report> {
    let mut lines = Vec::new();
    for line in &defs.lines {
        let start = midnight + line.day_start_min() * 60;
        lines.push(line_report(storage, line, start, now).await?);
    }
    let first = defs.lines.first().map_or(0, |l| l.day_start_min()) * 60;
    let (from, to) = (midnight + first, midnight + first + 86_400);
    let mut meter_rows = Vec::new();
    for m in meters {
        let s = read(storage, &m.tag, from, to.min(now)).await?;
        let first = s.iter().find(|x| x.1.is_finite()).map(|x| x.1);
        let last = s.iter().rev().find(|x| x.1.is_finite()).map(|x| x.1);
        meter_rows.push(MeterRow {
            label: m.label.clone(),
            unit: m.unit.clone(),
            reference: m.tag.reference.clone(),
            first,
            last,
            delta: match (first, last) {
                (Some(a), Some(b)) if b >= a => Some(b - a),
                _ => None,
            },
        });
    }
    let mut warnings = defs.warnings.clone();
    if defs.lines.is_empty() {
        warnings.push(
            "No production lines: mark a tag with source_config.production (see docs/templates.md in core)."
                .into(),
        );
    }
    Ok(Report {
        from,
        to,
        computed_at: now,
        lines,
        meters: meter_rows,
        warnings,
    })
}

fn fmt(c: &Cell) -> String {
    c.value.map_or(String::new(), |v| {
        format!("{v:.*}", c.decimals.clamp(0, 6) as usize)
    })
}

/// CSV: one line per line × period × figure.
pub fn csv(r: &Report, offset: i64) -> String {
    let mut out = String::from("line,period,from,to,partial,figure,value,unit\n");
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    for l in &r.lines {
        for p in l.shifts.iter().chain(std::iter::once(&l.day)) {
            let mut rows: Vec<Cell> = Vec::new();
            if let Some(m) = p.running_min {
                rows.push(Cell {
                    name: "Running".into(),
                    unit: "min".into(),
                    value: Some(m),
                    decimals: 0,
                    text: None,
                });
            }
            rows.extend(p.values.iter().cloned());
            rows.extend(p.derived.iter().cloned());
            for c in rows {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{}\n",
                    q(&l.line),
                    q(&p.name),
                    local(p.from, offset),
                    local(p.to, offset),
                    p.partial,
                    q(&c.name),
                    fmt(&c),
                    q(&c.unit)
                ));
            }
        }
    }
    out
}
